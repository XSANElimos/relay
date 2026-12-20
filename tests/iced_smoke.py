#!/usr/bin/env python3
"""Relay iced preview smoke test using only an isolated loopback Pi.

Usage:
    python -X utf8 -I -B tests/iced_smoke.py target/release/examples/preview.exe

The preview process owns the real iced UI and all interaction. It reads the
absolute RELAY_EVIDENCE_DIR path, writes the PNG evidence itself, and exits.
This script supplies the isolated Pi environment and local loopback SSE model.
"""

from __future__ import annotations

import argparse
import json
import struct
import subprocess
import sys
import time
import traceback
import uuid
from pathlib import Path
from typing import Any


SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pi_smoke as smoke
import ui_smoke


FIRST_PROMPT = "展示全局工作"
SECOND_BODY_PHRASE = "先用日常入口复测"
THIRD_BODY = "只核对，不修改"

REPLY_AFTER_INITIAL = "已更新工作台。"
REPLY_AFTER_UPDATED = "修改暂停，采样继续。"
REPLY_AFTER_INVALID = "已保留当前工作台。"

VOICE_BASIS = "你更关心哪些改动已经可以先使用。"
VOICE_IMPACT = "先交代可用结果，可以减少翻找过程的负担，但不改变任务、权限或预算。"
VOICE_PROPOSAL = ui_smoke.VOICE_PROPOSAL

CONTEXT_PREFIX = "[讨论上下文，仅定位，不代表同意执行]"
EXPECTED_ANCHOR_LABEL = f"核对日常版更新 · {ui_smoke.BUILD_SUGGESTION}"
EXPECTED_SCREENSHOTS = ("initial.png", "updated.png", "invalid.png")


def fixed_ui_tokens() -> ui_smoke.UiTokens:
    """Deterministic factory input; no random string is used as visible copy."""
    return ui_smoke.UiTokens(
        nonce="ICED",
        initial_prompt=FIRST_PROMPT,
        voice_basis=VOICE_BASIS,
        voice_impact=VOICE_IMPACT,
        voice_proposal=VOICE_PROPOSAL,
        scope_draft=SECOND_BODY_PHRASE,
        quote_draft=THIRD_BODY,
        selection_needle="核对",
        updated_reply=REPLY_AFTER_INITIAL,
        anchor_reply=REPLY_AFTER_UPDATED,
        restore_prompt="",
        restore_title="",
        restore_reply="",
        invalid_prompt="",
        invalid_ack=REPLY_AFTER_INVALID,
        ordinary_prompt="",
        ordinary_reply="",
    )


FIXED_TOKENS = fixed_ui_tokens()


def invalid_duplicate_view() -> dict[str, Any]:
    base_item = {
        "id": "duplicate-item",
        "workspace": "BLTINC",
        "title": "重复编号",
        "text": "重复条目不应覆盖最后有效帧。",
        "active": True,
    }
    return {
        "position": "start",
        "placeholder": "无效更新",
        "nodes": [
            {
                "kind": "section",
                "title": "重复编号",
                "dense": True,
                "entries": [
                    base_item,
                    {**base_item, "title": "重复编号二"},
                ],
            }
        ],
    }


def parse_quoted_user_message(text: str, description: str) -> tuple[dict[str, Any], str]:
    normalized = text.replace("\r\n", "\n").replace("\r", "\n")
    prefix = CONTEXT_PREFIX + " "
    smoke.check(
        normalized.startswith(prefix),
        f"{description}缺少引用上下文前缀：{normalized!r}",
    )
    remainder = normalized[len(prefix) :]
    smoke.check("\n" in remainder, f"{description}缺少上下文后的正文换行：{normalized!r}")
    payload_text, body = remainder.split("\n", 1)
    try:
        payload = json.loads(payload_text)
    except json.JSONDecodeError as exc:
        raise smoke.SmokeError(f"{description}引用锚点不是合法 JSON：{payload_text!r}") from exc
    smoke.check(isinstance(payload, dict), f"{description}引用锚点不是对象：{payload!r}")
    workspace = payload.get("workspace")
    item_id = payload.get("id")
    label = payload.get("label")
    smoke.check(
        workspace == "BLTINC" and item_id == "build",
        f"{description}引用范围应为 BLTINC/build，实际为 {workspace!r}/{item_id!r}",
    )
    smoke.check(
        label == EXPECTED_ANCHOR_LABEL,
        f"{description}引用标签不符：期望 {EXPECTED_ANCHOR_LABEL!r}，实际 {label!r}",
    )
    return payload, body


class IcedLocalPiServer(ui_smoke.UiLocalPiServer):
    """Loopback SSE model driven by request role and per-role counts."""

    def __init__(self) -> None:
        super().__init__(FIXED_TOKENS)
        self.user_requests = 0
        self.tool_requests = 0
        self.role_sequence: list[str] = []
        self.sent_texts: list[str] = []

    def _send_initial(self, handler: smoke._HttpHandler, record: smoke.RequestRecord) -> None:
        calls = [
            (
                "call_present_initial",
                "relay_present",
                {"view": ui_smoke.initial_view(FIXED_TOKENS)},
            ),
            (
                "call_suggest_voice",
                "relay_suggest",
                {
                    "basis": VOICE_BASIS,
                    "impact": VOICE_IMPACT,
                    "proposal": VOICE_PROPOSAL,
                },
            ),
        ]
        ok = self._send_tool_calls(handler, record, calls)
        self.mark_finished(record, aborted=not ok)

    def _send_updated(self, handler: smoke._HttpHandler, record: smoke.RequestRecord) -> None:
        view = ui_smoke.updated_view(FIXED_TOKENS)
        smoke.check(
            view.get("position") == "start",
            f"updated_view 不是输入置顶的重排视图：{view.get('position')!r}",
        )
        sections = [
            node for node in view.get("nodes", []) if isinstance(node, dict) and node.get("kind") == "section"
        ]
        smoke.check(
            bool(sections) and all(section.get("dense") is True for section in sections),
            "updated_view 不是紧凑布局",
        )
        calls = [
            (
                "call_present_updated",
                "relay_present",
                {"view": view},
            )
        ]
        ok = self._send_tool_calls(handler, record, calls)
        self.mark_finished(record, aborted=not ok)

    def _send_invalid_duplicate(
        self,
        handler: smoke._HttpHandler,
        record: smoke.RequestRecord,
    ) -> None:
        calls = [
            (
                "call_present_invalid_duplicate",
                "relay_present",
                {"view": invalid_duplicate_view()},
            )
        ]
        ok = self._send_tool_calls(handler, record, calls)
        self.mark_finished(record, aborted=not ok)

    def _send_fixed_text(
        self,
        handler: smoke._HttpHandler,
        record: smoke.RequestRecord,
        text: str,
    ) -> None:
        self.sent_texts.append(text)
        self._send_text(handler, record, [text])

    def dispatch(self, handler: smoke._HttpHandler, record: smoke.RequestRecord) -> None:
        role = record.last_role
        with self.condition:
            self.dispatched += 1
            self.role_sequence.append(role)
            if role == "user":
                self.user_requests += 1
                ordinal = self.user_requests
            elif role == "tool":
                self.tool_requests += 1
                ordinal = self.tool_requests
            else:
                ordinal = -1
            self.condition.notify_all()
        try:
            if role == "user":
                if ordinal == 1:
                    smoke.check(
                        record.last_user_text == FIRST_PROMPT,
                        f"第一条用户请求不符：{record.last_user_text!r}",
                    )
                    self._send_initial(handler, record)
                    return
                if ordinal == 2:
                    _payload, body = parse_quoted_user_message(
                        record.last_user_text,
                        "第二条用户请求",
                    )
                    smoke.check(
                        SECOND_BODY_PHRASE in body,
                        f"第二条用户请求正文缺少「{SECOND_BODY_PHRASE}」：{body!r}",
                    )
                    self._send_updated(handler, record)
                    return
                if ordinal == 3:
                    _payload, body = parse_quoted_user_message(
                        record.last_user_text,
                        "第三条用户请求",
                    )
                    smoke.check(
                        body.strip() == THIRD_BODY,
                        f"第三条用户请求正文不符：{body!r}",
                    )
                    self._send_invalid_duplicate(handler, record)
                    return
                raise smoke.SmokeError(f"收到意外的第 {ordinal} 条用户模型请求")

            if role == "tool":
                if ordinal == 1:
                    smoke.check(
                        "call_present_initial" in record.raw
                        and "call_suggest_voice" in record.raw,
                        "初始工具回合结果未同时包含 relay_present 与 relay_suggest",
                    )
                    self._send_fixed_text(handler, record, REPLY_AFTER_INITIAL)
                    return
                if ordinal == 2:
                    smoke.check(
                        "call_present_updated" in record.raw,
                        "第二次工具回合结果未包含重排 relay_present",
                    )
                    self._send_fixed_text(handler, record, REPLY_AFTER_UPDATED)
                    return
                if ordinal == 3:
                    smoke.check(
                        "call_present_invalid_duplicate" in record.raw,
                        "第三次工具回合结果未包含无效 relay_present",
                    )
                    self._send_fixed_text(handler, record, REPLY_AFTER_INVALID)
                    return
                raise smoke.SmokeError(f"收到意外的第 {ordinal} 条工具结果模型请求")

            raise smoke.SmokeError(f"收到意外角色的模型请求：{role!r}")
        except Exception as exc:
            detail = f"请求 #{record.index} 处理失败：{exc}\n{traceback.format_exc()}"
            self.mark_error(record, detail)
            try:
                handler._write_sse(record, b"data: [DONE]\n\n")
            except Exception:
                pass


def verify_png(path: Path) -> tuple[int, int, bytes]:
    smoke.check(path.is_file(), f"缺少预览截图：{path}")
    data = path.read_bytes()
    smoke.check(data.startswith(b"\x89PNG\r\n\x1a\n"), f"截图不是 PNG：{path}")
    smoke.check(
        len(data) >= 33 and data[8:16] == b"\x00\x00\x00\rIHDR",
        f"截图缺少有效 IHDR：{path}",
    )
    width, height = struct.unpack(">II", data[16:24])
    smoke.check(width > 0 and height > 0, f"截图尺寸无效：{path} {width}x{height}")
    smoke.check(
        data.endswith(b"\x00\x00\x00\x00IEND\xaeB`\x82"),
        f"截图缺少完整 IEND：{path}",
    )
    return width, height, data


def tail_text(path: Path, limit: int = 4000) -> str:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return text[-limit:]


def run_test(args: argparse.Namespace) -> int:
    preview_exe = Path(args.exe).expanduser().resolve()
    smoke.check(preview_exe.is_file(), f"找不到 iced 预览程序：{preview_exe}")
    repository = Path(__file__).resolve().parent.parent
    evidence_dir = (repository / "target" / "iced-evidence").resolve()
    evidence_dir.mkdir(parents=True, exist_ok=True)
    for name in EXPECTED_SCREENSHOTS:
        (evidence_dir / name).unlink(missing_ok=True)

    run_id = uuid.uuid4().hex
    run_root = smoke.create_temp_root(run_id)
    server = IcedLocalPiServer()
    tracker = smoke.ProcessTracker()
    stdout_path = run_root / "preview.stdout.txt"
    stderr_path = run_root / "preview.stderr.txt"
    succeeded = False
    try:
        unrelated_cwd = run_root / "无关 启始 目录"
        unrelated_cwd.mkdir(parents=True, exist_ok=True)
        relay_root = run_root / "Relay Iced 数据"
        agent_dir = run_root / "Pi 隔离 配置"
        child_temp = run_root / "子 临时"
        workspace = relay_root / "workspace"
        workspace.mkdir(parents=True, exist_ok=True)
        smoke.write_models_config(agent_dir, server.base_url)
        base_env = smoke.sanitized_environment()
        base_env.pop("RELAY_THEME", None)
        env = smoke.build_test_environment(base_env, relay_root, agent_dir, child_temp)
        env["RELAY_THEME"] = args.theme
        env["PI_OFFLINE"] = "1"
        env["RELAY_EVIDENCE_DIR"] = str(evidence_dir)
        node, cli, version = smoke.locate_pi(env)
        smoke.check(node.exists() and cli.exists(), "Pi 或 Node 不可用")
        smoke.log(
            f"iced 隔离测试：preview={preview_exe}，Pi {version}，"
            f"本地端 {server.base_url}，主题 {args.theme}，截图目录 {evidence_dir}"
        )

        with stdout_path.open("wb") as stdout_file, stderr_path.open("wb") as stderr_file:
            proc = subprocess.Popen(
                [str(preview_exe)],
                cwd=str(unrelated_cwd),
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=stdout_file,
                stderr=stderr_file,
            )
            deadline = time.monotonic() + args.timeout
            timed_out = False
            last_track = 0.0
            while True:
                returncode = proc.poll()
                if returncode is not None:
                    break
                now = time.monotonic()
                if now - last_track >= 0.25:
                    try:
                        tracker.refresh(proc.pid)
                    except Exception:
                        pass
                    last_track = now
                if now >= deadline:
                    timed_out = True
                    try:
                        tracker.refresh(proc.pid)
                    except Exception:
                        pass
                    proc.kill()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        pass
                    break
                time.sleep(0.08)

        smoke.log(f"iced 预览进程退出码：{returncode}（超时={timed_out}，时限 {args.timeout:.0f}s）")
        stdout_text = tail_text(stdout_path)
        stderr_text = tail_text(stderr_path)
        if stdout_text.strip():
            smoke.log("预览 stdout 末尾：" + stdout_text[-1200:].strip())
        if stderr_text.strip():
            smoke.log("预览 stderr 末尾：" + stderr_text[-1200:].strip())
        smoke.check(not timed_out, f"iced 预览进程在 {args.timeout:.0f}s 内未自行退出")
        smoke.check(
            returncode == 0,
            f"iced 预览进程失败，退出码 {returncode}；server errors={server.errors}",
        )

        smoke.wait_until(
            lambda: server.count() >= 6 and all(record.finished for record in server.requests),
            6,
            "六条本地模型请求完成",
        )
        time.sleep(0.2)
        smoke.check(not server.errors, "本地模拟端错误：" + "\n".join(server.errors)[-4000:])
        smoke.check(
            server.count() == 6,
            f"模型请求总数异常：期望 6，实际 {server.count()}；"
            + json.dumps(server.snapshot(), ensure_ascii=False),
        )
        smoke.check(
            server.role_sequence == ["user", "tool", "user", "tool", "user", "tool"],
            f"模型请求角色顺序异常：{server.role_sequence}",
        )
        smoke.check(
            server.sent_texts
            == [REPLY_AFTER_INITIAL, REPLY_AFTER_UPDATED, REPLY_AFTER_INVALID],
            f"模型收到/发出的收尾文本异常：{server.sent_texts}",
        )

        dimensions: dict[str, tuple[int, int]] = {}
        contents: dict[str, bytes] = {}
        for name in EXPECTED_SCREENSHOTS:
            width, height, data = verify_png(evidence_dir / name)
            dimensions[name] = (width, height)
            contents[name] = data
            smoke.log(f"已校验预览截图：{evidence_dir / name}（{width}x{height}，{len(data)} 字节）")
        smoke.check(
            contents["initial.png"] != contents["updated.png"],
            "initial.png 与 updated.png 文件内容完全相同，未体现重排",
        )

        smoke.log(
            "通过：iced 预览进程自主完成三步交互并退出；角色序列 "
            f"{server.role_sequence}，截图 {', '.join(EXPECTED_SCREENSHOTS)}"
        )
        succeeded = True
        if args.keep_temp:
            smoke.log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if not succeeded:
            smoke.log(f"HTTP 请求摘要：{json.dumps(server.snapshot(), ensure_ascii=False)}")
            if server.errors:
                smoke.log("本地模拟端错误：" + "\n".join(server.errors)[-4000:])
            smoke.log(f"临时证据保留在：{run_root}")
            for stream_name, path in (("stdout", stdout_path), ("stderr", stderr_path)):
                text = tail_text(path)
                if text.strip():
                    smoke.log(f"预览 {stream_name}：{text[-2000:]}")
        tracker.terminate_all_tracked()
        server.close()
        if succeeded and not args.keep_temp:
            time.sleep(0.2)
            note = smoke.recycle_owned_temp(run_root, run_id)
            if note:
                smoke.log(note)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Relay iced 独立预览进程烟雾测试（仅本机回环合成 SSE）"
    )
    parser.add_argument("exe", help="待测试的 target/release/examples/preview.exe 路径")
    parser.add_argument("--timeout", type=float, default=150.0, help="等待预览进程退出的秒数")
    parser.add_argument("--theme", choices=("light", "dark"), default="light", help="RELAY_THEME")
    parser.add_argument("--keep-temp", action="store_true", help="结束后保留隔离临时目录")
    args = parser.parse_args()
    return run_test(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        smoke.log("已中断")
        sys.exit(130)
    except smoke.SmokeError as exc:
        smoke.log(f"失败：{exc}")
        sys.exit(1)
