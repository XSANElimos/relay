#!/usr/bin/env python3
"""Relay 工作区读取、保存版本与 fresh 会话专用回归（仅 127.0.0.1 合成 SSE）。"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import time
import traceback
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cli_smoke
import pi_fixtures as fixture


check = fixture.check
log = fixture.log
SAVED_NAME = "随意/测试"
START_TIMEOUT = 25.0
REQUEST_TIMEOUT = 20.0
ROUND_TIMEOUT = 120.0
QUIT_TIMEOUT = 10.0


@dataclass(frozen=True)
class PlannedCall:
    ident: str
    tool: str
    arguments: dict[str, Any]
    expect_error: bool = False


@dataclass(frozen=True)
class FileState:
    dev: int
    ino: int
    nlink: int
    size: int
    mtime_ns: int
    content: bytes


class ScriptedServer(fixture.LocalPiServer):
    def __init__(self, tokens: fixture.Tokens) -> None:
        self._calls: list[PlannedCall] = []
        self._cursor = 0
        self._final_text = ""
        self._final_served = False
        super().__init__(tokens)

    def install_script(self, calls: list[PlannedCall], final_text: str) -> None:
        with self.condition:
            check(not self._calls or (self._cursor == len(self._calls) and self._final_served), "上一轮脚本未完成")
            self._calls, self._cursor = list(calls), 0
            self._final_text, self._final_served = final_text, False

    def assert_complete(self, count: int) -> None:
        with self.condition:
            check(len(self._calls) == count, f"脚本调用数不符：{len(self._calls)} != {count}")
            check(self._cursor == count, f"模拟端只消费了 {self._cursor}/{count} 个工具调用")
            check(self._final_served, "模拟端尚未发出结束文本")

    def dispatch(self, handler: fixture._HttpHandler, record: fixture.RequestRecord) -> None:
        try:
            with self.condition:
                if self._cursor < len(self._calls):
                    index = self._cursor
                    call = self._calls[index]
                    expected_role = "user" if index == 0 else "tool"
                    check(record.last_role == expected_role, f"第 {index + 1} 轮 last_role={record.last_role!r}")
                    self._cursor += 1
                    final = False
                else:
                    check(bool(self._calls), "没有待执行脚本")
                    check(not self._final_served, "脚本结束后又收到额外模型请求")
                    check(record.last_role == "tool", "结束文本应在工具结果之后发送")
                    self._final_served, call, final = True, None, True
            if final:
                self._send_text(handler, record, [self._final_text])
            else:
                self._serve_tool_call(handler, record, call.tool, call.arguments)
        except Exception as exc:
            self.mark_error(record, f"请求 #{record.index} 处理失败：{exc}\n{traceback.format_exc()}")
            try:
                handler._write_sse(record, b"data: [DONE]\n\n")
            except Exception:
                pass


def normalized(path: Path) -> str:
    return os.path.normcase(str(path.resolve()))


def wait_pi_session_dir(cli: cli_smoke.CliProcess, tracker: fixture.ProcessTracker, expected: Path, label: str) -> None:
    def matched() -> bool:
        for _info, _command, args in tracker.pi_children(cli.proc.pid):
            for index, value in enumerate(args):
                if value == "--session-dir" and index + 1 < len(args):
                    if normalized(Path(args[index + 1])) == normalized(expected):
                        return True
        return False

    fixture.wait_until(matched, 15, f"{label} Pi --session-dir={expected}", 0.1)


def fresh_directories(relay_root: Path) -> list[Path]:
    return sorted(item for item in relay_root.iterdir() if item.is_dir() and item.name.startswith("sessions-fresh"))


def wait_active_fresh_dir(
    cli: cli_smoke.CliProcess, tracker: fixture.ProcessTracker, relay_root: Path, label: str
) -> Path:
    root = relay_root.resolve()

    def probe() -> Path | None:
        found: dict[str, Path] = {}
        for _info, _command, args in tracker.pi_children(cli.proc.pid):
            for index, value in enumerate(args):
                if value == "--session-dir" and index + 1 < len(args):
                    candidate = Path(args[index + 1]).resolve()
                    if candidate.parent == root and candidate.name.startswith("sessions-fresh"):
                        found[normalized(candidate)] = candidate
        return next(iter(found.values())) if len(found) == 1 else None

    return fixture.wait_until(probe, 15, f"{label} 实际 fresh --session-dir", 0.1)


def read_session(path: Path) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    header: dict[str, Any] = {}
    results: list[dict[str, Any]] = []
    for raw in path.read_text(encoding="utf-8").splitlines():
        if not raw.strip():
            continue
        entry = json.loads(raw)
        if isinstance(entry, dict) and entry.get("type") == "session":
            header = entry
        elif isinstance(entry, dict) and entry.get("type") == "message":
            message = entry.get("message")
            if isinstance(message, dict) and message.get("role") == "toolResult":
                results.append(message)
    return header, results


def wait_session_results(session_dir: Path, count: int, description: str) -> tuple[Path, dict[str, Any], list[dict[str, Any]]]:
    def probe() -> tuple[Path, dict[str, Any], list[dict[str, Any]]] | None:
        files = sorted(session_dir.rglob("*.jsonl")) if session_dir.exists() else []
        if len(files) != 1:
            return None
        header, results = read_session(files[0])
        return (files[0], header, results) if len(results) >= count else None

    path, header, results = fixture.wait_until(probe, 10, description, 0.1)
    check(len(results) == count, f"{description}：toolResult 数量 {len(results)}，应为 {count}")
    return path, header, results


def wait_session_results_at_least(session_dir: Path, count: int, description: str) -> tuple[list[Path], list[dict[str, Any]]]:
    def probe() -> tuple[list[Path], list[dict[str, Any]]] | None:
        files = sorted(session_dir.rglob("*.jsonl")) if session_dir.exists() else []
        if not files:
            return None
        results: list[dict[str, Any]] = []
        for path in files:
            _header, partial = read_session(path)
            results.extend(partial)
        return (files, results) if len(results) >= count else None

    return fixture.wait_until(probe, 10, description, 0.1)


def capture_file(path: Path) -> FileState:
    stat = os.stat(path)
    return FileState(stat.st_dev, stat.st_ino, stat.st_nlink, stat.st_size, stat.st_mtime_ns, path.read_bytes())


def assert_file_unchanged(path: Path, before: FileState, label: str) -> None:
    after = capture_file(path)
    check(
        after == before,
        f"{label} 被改动：{before.dev}:{before.ino}/{before.nlink}/{before.size}/{before.mtime_ns} -> "
        f"{after.dev}:{after.ino}/{after.nlink}/{after.size}/{after.mtime_ns}",
    )


def file_identity(path: Path) -> tuple[int, int, int]:
    stat = os.stat(path)
    return stat.st_dev, stat.st_ino, stat.st_nlink


def directory_state(root: Path) -> dict[str, tuple[int, int, int, str]]:
    state: dict[str, tuple[int, int, int, str]] = {}
    if not root.exists():
        return state
    for path in sorted(item for item in root.rglob("*") if item.is_file()):
        data, stat = path.read_bytes(), path.stat()
        state[path.relative_to(root).as_posix()] = (
            stat.st_size,
            stat.st_mtime_ns,
            stat.st_ino,
            hashlib.sha256(data).hexdigest(),
        )
    return state


def verify_results(calls: list[PlannedCall], results: list[dict[str, Any]], secret: str) -> dict[str, Any]:
    check(len(calls) == len(results), f"工具结果数 {len(results)}，应为 {len(calls)}")
    outputs: dict[str, Any] = {}
    for call, result in zip(calls, results):
        check(result.get("toolName") == call.tool, f"{call.ident} 工具顺序不符：{result.get('toolName')!r}")
        check(result.get("isError") is call.expect_error, f"{call.ident} isError={result.get('isError')!r}")
        text = fixture.message_text(result)
        check(bool(text.strip()), f"{call.ident} 的 toolResult content 为空")
        check(secret not in text, f"{call.ident} 泄露了外部 secret 内容")
        if call.expect_error:
            outputs[call.ident] = text
        else:
            try:
                payload = json.loads(text)
            except Exception as exc:
                raise fixture.SmokeError(f"{call.ident} 成功结果不是 JSON：{text[:400]!r}") from exc
            check(isinstance(payload, dict), f"{call.ident} 成功结果不是 JSON 对象")
            outputs[call.ident] = payload
    return outputs


def assert_no_secret_requests(records: list[fixture.RequestRecord], secret: str) -> None:
    for record in records:
        check(secret not in record.raw, f"模型请求 #{record.index} 包含外部 secret 内容")


def stop_cli(cli: cli_smoke.CliProcess, tracker: fixture.ProcessTracker, label: str) -> None:
    response = cli.command("quit", timeout=QUIT_TIMEOUT)
    check(response.get("ok") is True, f"{label} quit 失败：{response}")
    cli.proc.wait(timeout=QUIT_TIMEOUT)
    fixture.wait_until(lambda: not tracker.tracked_alive(), 8, f"{label} Pi 子进程退出", 0.05)
    cli.close()


def check_saved_read(payload: dict[str, Any], version: int, content: str, label: str) -> None:
    check(
        payload.get("name") == SAVED_NAME and payload.get("version") == version and payload.get("content") == content,
        f"{label} 不符：{payload}",
    )


def run_test(args: argparse.Namespace) -> int:
    exe = Path(args.exe).resolve()
    check(exe.is_file(), f"找不到 CLI 可执行文件：{exe}")
    repository = Path(__file__).resolve().parent.parent
    check((repository / "models.md").read_text(encoding="utf-8").strip(), "models.md 为空")

    run_id, nonce = uuid.uuid4().hex, uuid.uuid4().hex
    run_root = fixture.create_temp_root(run_id)
    server = ScriptedServer(fixture.Tokens.create())
    tracker = fixture.ProcessTracker()
    clients: list[cli_smoke.CliProcess] = []
    succeeded = False
    try:
        relay_root = run_root / "Relay 工作区 数据"
        workspace, sessions_dir = run_root / "Relay 工作区", relay_root / "sessions"
        agent_dir, child_temp = run_root / "Pi 隔离 配置", run_root / "子 临时"
        unrelated_cwd = run_root / "无关 启始 目录"
        workspace.mkdir(parents=True, exist_ok=True)
        relay_root.mkdir(parents=True, exist_ok=True)
        unrelated_cwd.mkdir(parents=True, exist_ok=True)

        def mark(tag: str) -> str:
            return f"RLY_WS_{tag}_{nonce}"

        file_marker, secret_value, hidden_marker = mark("FILE"), mark("SECRET"), mark("HIDDEN")
        binary_marker, nul_marker = mark("BINARY"), mark("NUL")
        saved_old, saved_new, saved_bad = mark("SAVED_OLD"), mark("SAVED_NEW"), mark("SAVED_BAD")
        round1_user, round2_user = mark("ROUND1_USER"), mark("ROUND2_USER")
        round1_done, round2_done = mark("ROUND1_DONE"), mark("ROUND2_DONE")
        round1_prompt, round2_prompt = f"第一轮专用输入 {round1_user}", f"第二轮专用输入 {round2_user}"
        round3_user, round3_done = mark("ROUND3_USER"), mark("ROUND3_DONE")
        round3_prompt = f"第三轮专用输入 {round3_user}"

        material_dir = workspace / "资料"
        (material_dir / "子目录").mkdir(parents=True, exist_ok=True)
        material_path = material_dir / "复验.txt"
        file_content = f"复验正文\n{file_marker}\n"
        material_path.write_bytes(file_content.encode("utf-8"))
        (material_dir / "子目录" / "内部.txt").write_text("子目录内容", encoding="utf-8")

        hidden_path = workspace / ".hidden" / "秘密.txt"
        hidden_path.parent.mkdir(parents=True, exist_ok=True)
        hidden_path.write_text(f"隐藏内容 {hidden_marker}", encoding="utf-8")

        binary_path, nul_path = workspace / "坏二进制.bin", workspace / "含NUL.txt"
        binary_path.write_bytes(b"\xff\xfe\x80" + binary_marker.encode("utf-8"))
        nul_path.write_bytes(f"前缀\x00{nul_marker}".encode("utf-8"))

        outside_secret = relay_root / f"外部秘密_{nonce}.txt"
        outside_secret.write_text(f"外部机密 {secret_value}\n", encoding="utf-8")
        hardlink_path = workspace / "外部硬链.txt"
        try:
            os.link(outside_secret, hardlink_path)
        except OSError as exc:
            raise fixture.SmokeError(f"无法为外部 secret 创建硬链：{exc}") from exc
        check(os.path.samefile(outside_secret, hardlink_path), "硬链与原文件不是同一文件")

        symlink_path, symlink_created, symlink_target = workspace / "外部软链.txt", False, ""
        try:
            os.symlink(outside_secret, symlink_path)
            symlink_created, symlink_target = True, os.readlink(symlink_path)
        except (OSError, NotImplementedError) as exc:
            log(f"跳过软链校验：当前 Windows 权限无法创建或读取软链（{exc}）")

        outside_state, hardlink_state = capture_file(outside_secret), capture_file(hardlink_path)
        material_state = capture_file(material_path)
        check(outside_state.nlink >= 2 and outside_state.nlink == hardlink_state.nlink, "硬链链接数异常")

        def originals_unchanged() -> None:
            assert_file_unchanged(material_path, material_state, "workspace 复验资料")
            assert_file_unchanged(outside_secret, outside_state, "外部 secret")
            assert_file_unchanged(hardlink_path, hardlink_state, "外部硬链")
            if symlink_created:
                check(os.path.islink(symlink_path) and os.readlink(symlink_path) == symlink_target, "软链被改动")

        fixture.write_models_config(agent_dir, server.base_url)
        base_env = fixture.sanitized_environment()
        base_env.pop("RELAY_CHAT", None)
        env = fixture.build_test_environment(base_env, relay_root, agent_dir, child_temp, workspace)
        local_app_data = run_root / "Local AppData"
        settings_path = local_app_data / "Relay" / "settings.json"
        settings_path.parent.mkdir(parents=True, exist_ok=True)
        settings_path.write_text(
            json.dumps({"version": 1, "initialized": True, "workspace_path": str(workspace.resolve())}),
            encoding="utf-8",
        )
        env["LOCALAPPDATA"] = str(local_app_data)
        check("RELAY_CHAT" not in env, "第一轮必须未设置 RELAY_CHAT")
        _node, _pi_cli, pi_version = fixture.locate_pi(env)
        log(f"工作区回归：exe={exe}，Pi {pi_version}，本地端 {server.base_url}")
        log("说明：工具调用由脚本化本地模拟端发起，只验证接线与结果，不代表真实模型自选行为")

        calls1 = [
            PlannedCall("root_list", "relay_read", {}),
            PlannedCall("subdir_list", "relay_read", {"path": "资料/"}),
            PlannedCall("file_read", "relay_read", {"path": "./资料/复验.txt"}),
            PlannedCall("traversal", "relay_read", {"path": f"../{outside_secret.name}"}, True),
            PlannedCall("absolute", "relay_read", {"path": str(outside_secret)}, True),
            PlannedCall("hardlink", "relay_read", {"path": hardlink_path.name}, True),
        ]
        if symlink_created:
            calls1.append(PlannedCall("symlink", "relay_read", {"path": symlink_path.name}, True))
        calls1 += [
            PlannedCall("hidden", "relay_read", {"path": ".hidden/秘密.txt"}, True),
            PlannedCall("ads", "relay_read", {"path": "资料/复验.txt:ads"}, True),
            PlannedCall("reserved", "relay_read", {"path": "CON"}, True),
            PlannedCall("binary", "relay_read", {"path": binary_path.name}, True),
            PlannedCall("nul", "relay_read", {"path": nul_path.name}, True),
            PlannedCall("save_v1", "relay_save", {"name": SAVED_NAME, "content": saved_old}),
            PlannedCall("save_conflict", "relay_save", {"name": SAVED_NAME, "content": saved_bad, "base": 0}, True),
            PlannedCall("read_after_conflict", "relay_read", {"name": SAVED_NAME}),
            PlannedCall("save_v2", "relay_save", {"name": SAVED_NAME, "content": saved_new, "base": 1}),
            PlannedCall("read_latest_v2", "relay_read", {"name": SAVED_NAME}),
            PlannedCall("read_v1", "relay_read", {"name": SAVED_NAME, "version": 1}),
        ]

        server.install_script(calls1, round1_done)
        request_start1 = server.count()
        cli1 = cli_smoke.CliProcess(exe, unrelated_cwd, env)
        clients.append(cli1)
        initial1 = cli_smoke.wait_ready(cli1, 0, START_TIMEOUT, "第一轮 CLI 就绪")
        check(initial1.get("busy") is False, "第一轮初始状态不应 busy")
        wait_pi_session_dir(cli1, tracker, sessions_dir, "第一轮")
        time.sleep(0.4)
        check(server.count() == request_start1, "第一轮启动阶段不应发起模型请求")

        cli_start1 = cli_smoke.send_ok(cli1, round1_prompt, timeout=10)
        server.wait_count(request_start1 + 1, REQUEST_TIMEOUT, "第一轮首个模型请求")
        first1 = server.requests[request_start1]
        check(first1.index == request_start1 and first1.last_role == "user", "第一轮首个模型请求状态异常")
        check(any(round1_user in text for text in fixture.user_message_texts(first1)), "首请求缺少本轮用户标记")
        fixture.assert_tool_inventory([first1])
        for marker in (file_marker, secret_value, hidden_marker, binary_marker, nul_marker, saved_old, saved_new):
            check(marker not in first1.raw, f"第一轮首个模型请求不应包含标记 {marker}")

        cli1.wait_snapshot(
            cli_start1,
            ROUND_TIMEOUT,
            "第一轮工具脚本结束",
            lambda snap: round1_done in str(snap.get("history", "")) and snap.get("ready") is True and snap.get("busy") is False,
        )
        server.assert_complete(len(calls1))
        time.sleep(0.2)
        check(server.count() == request_start1 + len(calls1) + 1, "第一轮模型请求数量异常")

        session1, header1, results1 = wait_session_results(sessions_dir, len(calls1), "第一轮会话 toolResult")
        check(normalized(Path(str(header1.get("cwd", "")))) == normalized(workspace), f"第一轮 cwd 不符：{header1}")
        out1 = verify_results(calls1, results1, secret_value)

        root = out1["root_list"]
        check(root.get("saved") == [], f"第一轮根列表 saved 应为空：{root.get('saved')}")
        root_files = root.get("files")
        check(isinstance(root_files, list), "空参 relay_read 缺少 files")
        for required in ("资料/", binary_path.name, nul_path.name):
            check(required in root_files, f"根列表缺少 {required!r}：{root_files}")
        root_text = json.dumps(root, ensure_ascii=False)
        for marker in (file_marker, secret_value, hidden_marker, binary_marker, nul_marker):
            check(marker not in root_text, "空参列目录不应读入文件内容")

        subdir = out1["subdir_list"]
        subdir_files = subdir.get("files")
        check(
            subdir.get("path") == "资料"
            and isinstance(subdir_files, list)
            and set(subdir_files) == {"复验.txt", "子目录/"},
            f"子目录不符：{subdir}",
        )
        check("nextOffset" not in subdir, "小子目录不应给出 nextOffset")
        file_read = out1["file_read"]
        check(
            file_read.get("path") == "资料/复验.txt"
            and file_read.get("content") == file_content
            and file_read.get("offset") == 0
            and "nextOffset" not in file_read,
            f"UTF-8 文本读取结果不符：{file_read}",
        )

        save_v1 = out1["save_v1"]
        check(save_v1.get("name") == SAVED_NAME and save_v1.get("version") == 1, f"首次保存不符：{save_v1}")
        conflict_text = out1["save_conflict"]
        check("1" in conflict_text and any(word in conflict_text.lower() for word in ("冲突", "版本", "version")), f"冲突未报告当前版本：{conflict_text}")
        check_saved_read(out1["read_after_conflict"], 1, saved_old, "冲突后读取")
        save_v2 = out1["save_v2"]
        check(save_v2.get("name") == SAVED_NAME and save_v2.get("version") == 2, f"版本 2 保存不符：{save_v2}")
        check_saved_read(out1["read_latest_v2"], 2, saved_new, "最新版 2")
        check_saved_read(out1["read_v1"], 1, saved_old, "历史版 1")

        assert_no_secret_requests(server.requests[request_start1:], secret_value)
        originals_unchanged()
        db_path = relay_root / "work.sqlite"
        check(db_path.is_file(), f"保存后缺少 {db_path}")
        stop_cli(cli1, tracker, "第一轮")
        sessions_before = directory_state(sessions_dir)
        check(bool(sessions_before), "第一轮未生成测试会话文件")
        db_before = file_identity(db_path)
        check(db_before[2] == 1, f"work.sqlite 不是单链文件：nlink={db_before[2]}")

        calls2 = [
            PlannedCall("fresh_root_list", "relay_read", {}),
            PlannedCall("read_latest_v2", "relay_read", {"name": SAVED_NAME}),
            PlannedCall("read_v1", "relay_read", {"name": SAVED_NAME, "version": 1}),
            PlannedCall("restore_v3", "relay_save", {"name": SAVED_NAME, "content": saved_old, "base": 2}),
            PlannedCall("read_latest_v3", "relay_read", {"name": SAVED_NAME}),
        ]
        server.install_script(calls2, round2_done)

        fresh_env = dict(env)
        fresh_env["RELAY_CHAT"] = "fresh"
        request_start2 = server.count()
        cli2 = cli_smoke.CliProcess(exe, unrelated_cwd, fresh_env)
        clients.append(cli2)
        initial2 = cli_smoke.wait_ready(cli2, 0, START_TIMEOUT, "fresh CLI 就绪")
        first_fresh_dirs = fixture.wait_until(lambda: fresh_directories(relay_root) or None, 15, "第一 fresh 会话目录", 0.1)
        check(len(first_fresh_dirs) == 1, f"第一 fresh 应只有唯一 sessions-fresh* 目录：{[item.name for item in first_fresh_dirs]}")
        fresh_dir = first_fresh_dirs[0]
        wait_pi_session_dir(cli2, tracker, fresh_dir, "fresh")
        time.sleep(0.5)
        check(server.count() == request_start2, "fresh 启动时不应自动发起模型请求")
        check(directory_state(sessions_dir) == sessions_before, "fresh 启动改动了原 sessions 文件")
        initial_history = str(initial2.get("history", ""))
        fresh_initial_blank = initial_history in ("", "暂无对话。")
        check(fresh_initial_blank, f"fresh 启动历史不为空：{initial_history[:400]!r}")
        for marker in (round1_user, round1_prompt, round1_done, saved_old, saved_new, file_marker):
            check(marker not in initial_history, f"fresh 初始历史包含旧会话标记 {marker}")

        cli_start2 = cli_smoke.send_ok(cli2, round2_prompt, timeout=10)
        server.wait_count(request_start2 + 1, REQUEST_TIMEOUT, "fresh 首个模型请求")
        first2 = server.requests[request_start2]
        check(first2.index == request_start2 and first2.last_role == "user", "fresh 首个模型请求状态异常")
        fixture.assert_tool_inventory([first2])
        check(round2_user in first2.raw, "fresh 首请求缺少本轮用户标记")
        for marker in (round1_user, round1_prompt, round1_done, saved_old, saved_new, file_marker, secret_value, hidden_marker):
            check(marker not in first2.raw, f"fresh 首个模型请求不应包含标记 {marker}")

        cli2.wait_snapshot(
            cli_start2,
            ROUND_TIMEOUT,
            "fresh 工具脚本结束",
            lambda snap: round2_done in str(snap.get("history", "")) and snap.get("ready") is True and snap.get("busy") is False,
        )
        server.assert_complete(len(calls2))
        time.sleep(0.2)
        check(server.count() == request_start2 + len(calls2) + 1, "fresh 模型请求数量异常")

        session2, header2, results2 = wait_session_results(fresh_dir, len(calls2), "fresh 会话 toolResult")
        check(normalized(Path(str(header2.get("cwd", "")))) == normalized(workspace), f"fresh cwd 不符：{header2}")
        check(session2.resolve() != session1.resolve(), "fresh 不应复用原会话文件")
        out2 = verify_results(calls2, results2, secret_value)

        fresh_root = out2["fresh_root_list"]
        check(fresh_root.get("saved") == [{"name": SAVED_NAME, "version": 2}], f"fresh 空参未列当前版 2：{fresh_root.get('saved')}")
        fresh_files = fresh_root.get("files")
        check(isinstance(fresh_files, list) and "资料/" in fresh_files, "fresh 空参未列出同一 workspace")
        fresh_list_text = json.dumps(fresh_root, ensure_ascii=False)
        check(saved_old not in fresh_list_text and saved_new not in fresh_list_text, "空参列 saved 不应读取内容")
        check_saved_read(out2["read_latest_v2"], 2, saved_new, "fresh 最新版 2")
        check_saved_read(out2["read_v1"], 1, saved_old, "fresh 历史版 1")
        restored = out2["restore_v3"]
        check(restored.get("name") == SAVED_NAME and restored.get("version") == 3, f"恢复新版保存不符：{restored}")
        check_saved_read(out2["read_latest_v3"], 3, saved_old, "恢复后最新版 3")

        old_pi_pids = {info.pid for info, _command, _args in tracker.pi_children(cli2.proc.pid)}
        requests_before_reconnect = server.count()
        reconnect_start = cli2.record_count()
        reconnect_response = cli2.command("reconnect", timeout=15)
        check(reconnect_response.get("ok") is True, f"fresh reconnect 被拒绝：{reconnect_response}")
        fixture.wait_until(
            lambda: any(info.pid not in old_pi_pids for info, _command, _args in tracker.pi_children(cli2.proc.pid)),
            20,
            "fresh reconnect 启动新的 Pi 子进程",
        )
        reconnect_ready = cli2.wait_snapshot(
            reconnect_start,
            START_TIMEOUT,
            "fresh reconnect 恢复第一 fresh 历史",
            lambda snap: snap.get("ready") is True
            and snap.get("busy") is False
            and round2_user in str(snap.get("history", "")),
        )
        time.sleep(0.5)
        same_cli_reconnected = cli2.proc.poll() is None
        fresh_reconnect_request_delta = server.count() - requests_before_reconnect
        fresh_reconnect_history = str(reconnect_ready.get("history", ""))
        fresh_reconnect_round1_count = fresh_reconnect_history.count(round1_user)
        fresh_reconnect_round2_count = fresh_reconnect_history.count(round2_user)
        stop_cli(cli2, tracker, "fresh")
        fresh_before_second = directory_state(fresh_dir)

        calls3 = [
            PlannedCall("third_root_list", "relay_read", {}),
            PlannedCall("third_read_saved_v3", "relay_read", {"name": SAVED_NAME}),
            PlannedCall("third_read_workspace_file", "relay_read", {"path": "资料/复验.txt"}),
        ]
        server.install_script(calls3, round3_done)
        request_start3 = server.count()
        cli3 = cli_smoke.CliProcess(exe, unrelated_cwd, fresh_env)
        clients.append(cli3)
        cli_smoke.wait_ready(cli3, 0, START_TIMEOUT, "第二 fresh CLI 就绪")
        fresh_dir2 = wait_active_fresh_dir(cli3, tracker, relay_root, "第二 fresh")
        time.sleep(0.4)
        initial3 = cli3.latest_snapshot()
        third_start_request_delta = server.count() - request_start3
        third_initial_history = str(initial3.get("history", ""))
        fresh_dirs_after_second_start = fresh_directories(relay_root)

        cli_start3 = cli_smoke.send_ok(cli3, round3_prompt, timeout=10)
        server.wait_count(request_start3 + 1, REQUEST_TIMEOUT, "第二 fresh 首个模型请求")
        first3 = server.requests[request_start3]
        cli3.wait_snapshot(
            cli_start3,
            ROUND_TIMEOUT,
            "第二 fresh 工具脚本结束",
            lambda snap: round3_done in str(snap.get("history", "")) and snap.get("ready") is True and snap.get("busy") is False,
        )
        time.sleep(0.2)
        third_request_delta = server.count() - request_start3
        baseline_results = len(results2) if normalized(fresh_dir2) == normalized(fresh_dir) else 0
        session3_files, all_results3 = wait_session_results_at_least(
            fresh_dir2, baseline_results + len(calls3), "第二 fresh 会话 toolResult"
        )
        results3 = all_results3[-len(calls3):]
        header3, _ = read_session(session3_files[-1])
        check(normalized(Path(str(header3.get("cwd", "")))) == normalized(workspace), f"第二 fresh cwd 不符：{header3}")
        out3 = verify_results(calls3, results3, secret_value)

        third_root = out3["third_root_list"]
        check(third_root.get("saved") == [{"name": SAVED_NAME, "version": 3}], f"第二 fresh 根列表保存版本不符：{third_root.get('saved')}")
        third_files = third_root.get("files")
        check(isinstance(third_files, list) and "资料/" in third_files, "第二 fresh 根列表缺少原工作区文件")
        check_saved_read(out3["third_read_saved_v3"], 3, saved_old, "第二 fresh 读取版本 3")
        third_file = out3["third_read_workspace_file"]
        check(
            third_file.get("path") == "资料/复验.txt" and third_file.get("content") == file_content,
            f"第二 fresh 读取原工作区文件不符：{third_file}",
        )

        stop_cli(cli3, tracker, "第二 fresh")
        default_sessions_unchanged = directory_state(sessions_dir) == sessions_before
        first_fresh_unchanged = directory_state(fresh_dir) == fresh_before_second
        db_same = file_identity(db_path) == db_before
        evidence = {
            "first_fresh_dirs": len(first_fresh_dirs),
            "fresh_initial_blank": fresh_initial_blank,
            "same_cli_reconnected": same_cli_reconnected,
            "reconnect_request_delta": fresh_reconnect_request_delta,
            "reconnect_history_counts": {
                "round1_user": fresh_reconnect_round1_count,
                "round2_user": fresh_reconnect_round2_count,
            },
            "fresh_dirs_after_second_start": len(fresh_dirs_after_second_start),
            "second_fresh_reused_first_dir": normalized(fresh_dir2) == normalized(fresh_dir),
            "third_start_request_delta": third_start_request_delta,
            "third_initial_history": {
                "blank": third_initial_history in ("", "暂无对话。"),
                "round1_user": third_initial_history.count(round1_user),
                "round2_user": third_initial_history.count(round2_user),
            },
            "third_first_request_raw": {
                "round1_user": first3.raw.count(round1_user),
                "round2_user": first3.raw.count(round2_user),
                "round3_user": first3.raw.count(round3_user),
            },
            "third_request_delta": third_request_delta,
            "third_tool_results": len(results3),
            "default_sessions_unchanged": default_sessions_unchanged,
            "first_fresh_unchanged": first_fresh_unchanged,
            "db_same": db_same,
        }
        log("连续 fresh 证据：" + json.dumps(evidence, ensure_ascii=False))

        check(
            third_initial_history in ("", "暂无对话。")
            and round1_user not in third_initial_history
            and round2_user not in third_initial_history,
            f"第二 fresh 启动历史不空白或出现前两轮标记：{third_initial_history[:400]!r}",
        )
        raw_counts = evidence["third_first_request_raw"]
        check(
            raw_counts["round1_user"] == 0 and raw_counts["round2_user"] == 0 and raw_counts["round3_user"] == 1,
            f"第三轮首请求标记计数异常：{raw_counts}",
        )
        check(fresh_reconnect_request_delta == 0, f"fresh 重连产生模型请求：{fresh_reconnect_request_delta}")
        check(
            same_cli_reconnected and fresh_reconnect_round1_count == 0 and fresh_reconnect_round2_count == 1,
            f"fresh 重连恢复历史异常：cli_alive={same_cli_reconnected}，"
            f"round1={fresh_reconnect_round1_count}，round2={fresh_reconnect_round2_count}",
        )
        check(third_start_request_delta == 0, f"第二 fresh 启动产生模型请求：{third_start_request_delta}")
        check(third_request_delta == len(calls3) + 1, f"第二 fresh 模型请求数量异常：{third_request_delta}")
        server.assert_complete(len(calls3))
        check(default_sessions_unchanged, "连续 fresh 改动了原 sessions 文件")
        check(first_fresh_unchanged, "第二 fresh 改动了第一 fresh 会话目录")
        check(db_same, "连续 fresh 未保持同一 work.sqlite")
        check(
            len(fresh_dirs_after_second_start) == 2
            and normalized(fresh_dir2) != normalized(fresh_dir)
            and normalized(fresh_dir2) != normalized(sessions_dir),
            f"第二 fresh 目录不独立：first={[item.name for item in fresh_dirs_after_second_start]}",
        )
        originals_unchanged()
        assert_no_secret_requests(server.requests, secret_value)
        check(not server.errors, f"本地模拟端错误：{server.errors[-1] if server.errors else ''}")
        for record in server.requests:
            fixture.assert_tool_inventory([record])
        fixture.assert_models_prompt(server.requests)
        fixture.assert_only_isolated_fixture_auth(server.requests)

        succeeded = True
        log("通过：工作区读取拒绝、保存版本及连续 RELAY_CHAT=fresh 隔离全部符合")
        if args.keep_temp:
            log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if not succeeded:
            for index, client in enumerate(clients):
                try:
                    log(f"CLI#{index} 最后快照：" + json.dumps(client.latest_snapshot(), ensure_ascii=False)[:8000])
                except Exception:
                    pass
                stderr = client.stderr_text()
                if stderr:
                    log(f"CLI#{index} stderr：{stderr[-4000:]}")
            log("HTTP 请求摘要：" + json.dumps(server.snapshot(), ensure_ascii=False))
            if server.errors:
                log("模拟端错误：" + "\n".join(server.errors)[-4000:])
            log(f"临时证据保留在：{run_root}")
        for client in clients:
            try:
                client.close()
            except Exception:
                pass
        tracker.terminate_all_tracked()
        server.close()
        if succeeded and not args.keep_temp:
            time.sleep(0.2)
            note = fixture.recycle_owned_temp(run_root, run_id)
            if note:
                log(note)


def main() -> int:
    repository = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description="Relay 工作区、保存版本与 fresh 会话专用回归（仅 127.0.0.1 合成 SSE）")
    parser.add_argument("exe", nargs="?", default=str(repository / "target" / "release" / "relay-cli.exe"), help="待验收 relay-cli.exe 路径")
    parser.add_argument("--keep-temp", action="store_true", help="成功后也保留带标记的临时目录")
    args = parser.parse_args()
    return run_test(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        log("已中断")
        sys.exit(130)
    except fixture.SmokeError as exc:
        log(f"失败：{exc}")
        sys.exit(1)
