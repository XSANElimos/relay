#!/usr/bin/env python3
"""Relay JSONL CLI smoke test using pi_fixtures.py's loopback Pi fixture."""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
import threading
import time
import uuid
from pathlib import Path
from typing import Any, Callable

sys.path.insert(0, str(Path(__file__).resolve().parent))
import pi_fixtures as fixture


def check(condition: bool, message: str) -> None:
    fixture.check(condition, message)


class CliProcess:
    def __init__(self, exe: Path, cwd: Path, env: dict[str, str]) -> None:
        startup = subprocess.STARTUPINFO()
        startup.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 0x00000001)
        startup.wShowWindow = 0
        creation_flags = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
        self.proc = subprocess.Popen(
            [str(exe)],
            cwd=str(cwd),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
            startupinfo=startup,
            creationflags=creation_flags,
        )
        self.condition = threading.Condition()
        self.records: list[dict[str, Any]] = []
        self.stderr_chunks: list[bytes] = []
        self.write_lock = threading.Lock()
        self.reader = threading.Thread(target=self._read_stdout, name="relay-cli-stdout", daemon=True)
        self.stderr_reader = threading.Thread(target=self._read_stderr, name="relay-cli-stderr", daemon=True)
        self.reader.start()
        self.stderr_reader.start()

    def _read_stdout(self) -> None:
        assert self.proc.stdout is not None
        while True:
            line = self.proc.stdout.readline()
            if not line:
                break
            line = line.rstrip(b"\n")
            if line.endswith(b"\r"):
                line = line[:-1]
            if not line:
                continue
            try:
                record = json.loads(line.decode("utf-8"))
            except Exception as exc:
                record = {"type": "_bad_json", "error": str(exc)}
            with self.condition:
                self.records.append(record)
                self.condition.notify_all()

    def _read_stderr(self) -> None:
        assert self.proc.stderr is not None
        while True:
            chunk = self.proc.stderr.read(4096)
            if not chunk:
                break
            with self.condition:
                self.stderr_chunks.append(chunk)
                if sum(len(item) for item in self.stderr_chunks) > 131072:
                    self.stderr_chunks = self.stderr_chunks[-32:]

    def stderr_text(self) -> str:
        with self.condition:
            return b"".join(self.stderr_chunks).decode("utf-8", "replace")

    def record_count(self) -> int:
        with self.condition:
            return len(self.records)

    def records_since(self, index: int) -> list[dict[str, Any]]:
        with self.condition:
            return list(self.records[index:])

    def send_payload(self, payload: dict[str, Any]) -> None:
        check(self.proc.stdin is not None, "CLI stdin 未建立")
        encoded = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8") + b"\n"
        with self.write_lock:
            self.proc.stdin.write(encoded)
            self.proc.stdin.flush()

    def send_raw(self, line: str) -> None:
        check(self.proc.stdin is not None, "CLI stdin 未建立")
        with self.write_lock:
            self.proc.stdin.write(line.encode("utf-8") + b"\n")
            self.proc.stdin.flush()

    def wait_record(
        self,
        start_index: int,
        timeout: float,
        description: str,
        predicate: Callable[[dict[str, Any]], bool],
    ) -> dict[str, Any]:
        def found() -> dict[str, Any] | None:
            with self.condition:
                for record in self.records[start_index:]:
                    if predicate(record):
                        return record
            if self.proc.poll() is not None:
                raise fixture.SmokeError(
                    f"CLI 已退出（code={self.proc.returncode}），等待 {description} 失败；stderr:\n{self.stderr_text()}"
                )
            return None

        return fixture.wait_until(found, timeout, description, 0.03)

    def command(self, op: str, timeout: float = 10, **fields: Any) -> dict[str, Any]:
        start = self.record_count()
        self.send_payload({"op": op, **fields})
        return self.wait_record(
            start,
            timeout,
            f"CLI 响应 {op}",
            lambda record: record.get("type") == "response" and record.get("op") == op,
        )

    def wait_snapshot(
        self,
        start_index: int,
        timeout: float,
        description: str,
        predicate: Callable[[dict[str, Any]], bool],
    ) -> dict[str, Any]:
        return self.wait_record(
            start_index,
            timeout,
            description,
            lambda record: record.get("type") == "snapshot" and predicate(record),
        )

    def latest_snapshot(self) -> dict[str, Any]:
        with self.condition:
            for record in reversed(self.records):
                if record.get("type") == "snapshot":
                    return record
        raise fixture.SmokeError("CLI 尚未输出 snapshot")

    def close_stdin(self) -> None:
        if self.proc.stdin is not None and not self.proc.stdin.closed:
            try:
                self.proc.stdin.close()
            except OSError:
                pass

    def close(self, timeout: float = 8) -> None:
        self.close_stdin()
        if self.proc.poll() is None:
            try:
                self.proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                try:
                    self.proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    self.proc.kill()
                    self.proc.wait(timeout=3)
        for stream in (self.proc.stdout, self.proc.stderr):
            if stream is not None:
                try:
                    stream.close()
                except OSError:
                    pass
        for thread in (self.reader, self.stderr_reader):
            thread.join(timeout=2)


def send_ok(cli: CliProcess, text: str, timeout: float = 10) -> int:
    start = cli.record_count()
    response = cli.command("send", timeout=timeout, text=text)
    check(response.get("ok") is True, f"send 被拒绝：{response}")
    return start


def wait_ready(cli: CliProcess, start: int, timeout: float, description: str) -> dict[str, Any]:
    return cli.wait_snapshot(
        start,
        timeout,
        description,
        lambda snap: snap.get("ready") is True and snap.get("busy") is False,
    )


def sleep_until(target: float) -> None:
    remaining = target - time.monotonic()
    if remaining > 0:
        time.sleep(remaining)


def run_test(args: argparse.Namespace) -> int:
    exe = Path(args.exe).resolve()
    check(exe.is_file(), f"找不到 CLI 可执行文件：{exe}")
    repository = Path(__file__).resolve().parent.parent
    models_text = (repository / "models.md").read_text(encoding="utf-8")
    run_id = uuid.uuid4().hex
    tokens = fixture.Tokens.create()
    run_root = fixture.create_temp_root(run_id)
    server = fixture.LocalPiServer(tokens)
    tracker = fixture.ProcessTracker()
    clients: list[CliProcess] = []
    succeeded = False
    try:
        relay_root = run_root / "Relay CLI 数据"
        agent_dir = run_root / "Pi 隔离 配置"
        child_temp = run_root / "子 临时"
        workspace = run_root / "Relay 工作区"
        unrelated_cwd = run_root / "无关 启始 目录"
        workspace.mkdir(parents=True, exist_ok=True)
        unrelated_cwd.mkdir(parents=True, exist_ok=True)
        fixture.write_models_config(agent_dir, server.base_url)
        base_env = fixture.sanitized_environment()
        env = fixture.build_test_environment(base_env, relay_root, agent_dir, child_temp, workspace)
        local_app_data = run_root / "Local AppData"
        settings_path = local_app_data / "Relay" / "settings.json"
        settings_path.parent.mkdir(parents=True, exist_ok=True)
        settings_path.write_text(json.dumps({"version": 1, "initialized": True, "workspace_path": str(workspace.resolve())}), encoding="utf-8")
        env["LOCALAPPDATA"] = str(local_app_data)
        _node, _pi_cli, pi_version = fixture.locate_pi(env)
        check(models_text.strip(), "models.md 为空")
        fixture.log(f"CLI 测试：exe={exe}，Pi {pi_version}，本地端 {server.base_url}")

        cli = CliProcess(exe, unrelated_cwd, env)
        clients.append(cli)
        initial = wait_ready(cli, 0, 25, "CLI 首次就绪")
        check(initial.get("busy") is False, "初始 snapshot 不应为运行中")
        fixture.wait_until(lambda: not server.requests, 2, "启动阶段不发起模型请求")

        snapshot_start = cli.record_count()
        snapshot_response = cli.command("snapshot")
        check(snapshot_response.get("ok") is True, f"snapshot 响应失败：{snapshot_response}")
        cli.wait_snapshot(
            snapshot_start,
            5,
            "snapshot 命令强制输出当前快照",
            lambda snap: str(snap.get("status", "")) == str(initial.get("status", "")),
        )

        secret_probe = "RLY_INPUT_MUST_NOT_ECHO_" + tokens.nonce
        invalid_start = cli.record_count()
        cli.send_raw(json.dumps({"op": "run", "text": secret_probe}, ensure_ascii=False))
        invalid = cli.wait_record(
            invalid_start,
            5,
            "拒绝未知操作",
            lambda record: record.get("type") == "response" and record.get("ok") is False,
        )
        check(secret_probe not in json.dumps(invalid, ensure_ascii=False), "错误响应泄露了输入")
        invalid_start = cli.record_count()
        cli.send_payload({"op": "send", "text": tokens.task_a, "extra": secret_probe})
        invalid = cli.wait_record(
            invalid_start,
            5,
            "拒绝多余字段",
            lambda record: record.get("type") == "response" and record.get("ok") is False,
        )
        check(secret_probe not in json.dumps(invalid, ensure_ascii=False), "字段错误泄露了输入")
        check(server.count() == 0, "无效命令触发了模型请求")

        a_start = send_ok(cli, tokens.task_a)
        stream_snapshot = cli.wait_snapshot(
            a_start,
            12,
            "流式片段先于结束可见",
            lambda snap: tokens.stream_a1 in str(snap.get("history", "")) and snap.get("busy") is True,
        )
        request_a = server.wait_request(0, 5, "任务 A 本地请求", lambda item: tokens.task_a in item.last_user_text)
        check(not request_a.finished, "看到流式片段时本地请求已结束")
        check("模型处理中" in str(stream_snapshot.get("status", "")), "流式期间状态应为模型处理中")

        correction_start = send_ok(cli, tokens.correction)
        cli.wait_snapshot(
            correction_start,
            5,
            "运行时纠正进入历史",
            lambda snap: tokens.correction in str(snap.get("history", "")) and snap.get("busy") is True,
        )
        server.events["a_release"].set()
        cli.wait_snapshot(
            correction_start,
            25,
            "纠正后的最终回复",
            lambda snap: tokens.a_final in str(snap.get("history", "")) and snap.get("ready") is True,
        )
        correction_request = server.wait_request(
            1,
            8,
            "携带运行时纠正的模型请求",
            lambda item: tokens.correction in item.last_user_text,
        )
        check(tokens.stream_a1 in correction_request.raw, "纠正请求缺少已流出的首段内容")
        check(tokens.stream_a2 in correction_request.raw, "纠正请求缺少完整首轮内容")

        b_start = send_ok(cli, tokens.task_b)
        server.wait_event("b_first_sent", 10, "任务 B 首段流")
        server.events["b_tool_gate"].set()
        suggestion_snapshot = cli.wait_snapshot(
            b_start,
            25,
            "事件建议与任务 B 完成",
            lambda snap: tokens.proposal in str(snap.get("notices", ""))
            and tokens.b_final in str(snap.get("history", ""))
            and snap.get("ready") is True,
        )
        notices = str(suggestion_snapshot.get("notices", ""))
        for marker in (tokens.basis, tokens.impact, tokens.proposal, "实时建议"):
            check(marker in notices, f"建议区缺少 {marker}")
        proposals = suggestion_snapshot.get("proposals", [])
        suggestion = next(
            (
                item
                for item in proposals
                if isinstance(item, dict)
                and item.get("proposal") is True
                and item.get("title") == tokens.proposal
            ),
            None,
        )
        check(suggestion is not None, "独立建议未保留 proposal/title")
        check(str(suggestion.get("id", "")).startswith("host:"), "独立建议缺少 host: 身份")
        check(tokens.basis in str(suggestion.get("text", "")), "独立建议缺少依据")
        check(tokens.impact in str(suggestion.get("text", "")), "独立建议缺少影响")
        check("未预约唤醒" in str(suggestion_snapshot.get("wake", "")), "建议不应产生唤醒预约")

        before_stop = server.count()
        server.events["stop_disconnected"].clear()
        stop_start = send_ok(cli, tokens.stop_task)
        cli.wait_snapshot(
            stop_start,
            12,
            "停止前流式片段",
            lambda snap: tokens.stop_chunk in str(snap.get("history", "")) and snap.get("busy") is True,
        )
        check(not server.requests[before_stop].finished, "停止前本地流已结束")
        stop_response = cli.command("stop")
        check(stop_response.get("ok") is True, f"stop 被拒绝：{stop_response}")
        server.wait_event("stop_disconnected", 12, "停止后本地 SSE 断开")
        stop_record = server.requests[before_stop]
        fixture.wait_until(lambda: stop_record.finished and stop_record.aborted, 8, "停止请求被标记中止")
        cli.wait_snapshot(
            stop_start,
            12,
            "停止后恢复非运行状态",
            lambda snap: snap.get("busy") is False
            and "已停止" in str(snap.get("status", ""))
            and tokens.stop_chunk in str(snap.get("history", "")),
        )
        time.sleep(0.5)
        check(server.count() == before_stop + 1, "停止后发生自动重放或额外请求")

        wait_ready(cli, stop_start, 12, "断线测试前就绪")
        pi_entries = fixture.wait_until(
            lambda: tracker.pi_children(cli.proc.pid),
            10,
            "定位 CLI 启动的 Pi 子进程",
        )
        streaming_info = pi_entries[0][0]
        count_before_drop = server.count()
        server.events["drop_streaming"].clear()
        drop_start = send_ok(cli, tokens.drop_task)
        server.wait_event("drop_streaming", 12, "断线前流式片段")
        cli.wait_snapshot(
            drop_start,
            12,
            "断线前显示首个片段",
            lambda snap: tokens.drop_chunk in str(snap.get("history", "")) and snap.get("busy") is True,
        )
        drop_record = server.wait_request(
            count_before_drop,
            12,
            "进行中断线任务请求",
            lambda item: tokens.drop_task in item.last_user_text,
        )
        check(not drop_record.finished, "断线前本地 SSE 已结束")
        check(tracker.terminate(streaming_info), "无法终止进行中 Pi 子进程")
        fixture.wait_until(lambda: not tracker.alive(streaming_info), 6, "旧 Pi 退出")
        server.wait_http_closed(drop_record, 12, "断线后本地 SSE 关闭")
        check(drop_record.aborted, "断线后本地 SSE 未标记中止")
        local_incomplete = "本地片段，连接中断，回复未完成"
        cli.wait_snapshot(
            drop_start,
            12,
            "断线后保留本地未完成片段",
            lambda snap: snap.get("disconnected") is True
            and tokens.drop_chunk in str(snap.get("history", ""))
            and local_incomplete in str(snap.get("history", "")),
        )
        sleep_until(time.monotonic() + 0.6)
        check(server.count() == count_before_drop + 1, "断线等待期间自动重放旧请求")

        reconnect_start = cli.record_count()
        reconnect_response = cli.command("reconnect", timeout=12)
        check(reconnect_response.get("ok") is True, f"reconnect 被拒绝：{reconnect_response}")
        fixture.wait_until(
            lambda: next(
                (entry for entry in tracker.pi_children(cli.proc.pid) if entry[0].pid != streaming_info.pid),
                None,
            ),
            20,
            "重连启动新的 Pi 子进程",
        )
        reconnect_ready = wait_ready(cli, reconnect_start, 25, "断线重连恢复就绪")
        sleep_until(time.monotonic() + 0.6)
        check(server.count() == count_before_drop + 1, "重连时自动重放旧模型请求")
        reconnect_history = str(reconnect_ready.get("history", ""))
        check(tokens.drop_chunk in reconnect_history, "重连后可见片段丢失")
        check(reconnect_history.count(local_incomplete) == 1, "重连后本地未完成标记次数异常")

        count_before_reconnect_message = server.count()
        resume_start = send_ok(cli, tokens.reconnect_task)
        cli.wait_snapshot(
            resume_start,
            20,
            "重连后新消息完成",
            lambda snap: tokens.reconnect_reply in str(snap.get("history", "")) and snap.get("ready") is True,
        )
        reconnect_record = server.wait_request(
            count_before_reconnect_message,
            8,
            "重连后的新模型请求",
            lambda item: tokens.reconnect_task in item.last_user_text,
        )
        reconnect_users = fixture.user_message_texts(reconnect_record)
        for marker in (tokens.task_a, tokens.correction, tokens.task_b, tokens.drop_task, tokens.reconnect_task):
            count = sum(text.count(marker) for text in reconnect_users)
            check(count == 1, f"重连请求中 {marker} 出现 {count} 次")
        check(not any(tokens.drop_chunk in text for text in reconnect_users), "本地未完成片段被当作已完成轮次重放")
        check(server.count() == count_before_reconnect_message + 1, "重连后单条输入产生额外请求")

        wait_ready(cli, resume_start, 12, "取消预约测试前就绪")
        schedule1_started = time.monotonic()
        schedule1_start = send_ok(cli, tokens.schedule1)
        cli.wait_snapshot(
            schedule1_start,
            15,
            "登记第一个预约",
            lambda snap: snap.get("can_allow") is True
            and snap.get("can_cancel") is True
            and tokens.wake_reason1 in str(snap.get("wake", ""))
            and "待确认" in str(snap.get("wake", "")),
        )
        wait_ready(cli, schedule1_start, 12, "第一个预约登记完成")
        schedule2_start = send_ok(cli, tokens.schedule2)
        cli.wait_snapshot(
            schedule2_start,
            15,
            "第二个预约不覆盖现有预约",
            lambda snap: "未覆盖现有预约" in str(snap.get("history", "")) and snap.get("ready") is True,
        )
        latest_wake = str(cli.latest_snapshot().get("wake", ""))
        check(tokens.wake_reason1 in latest_wake, "现有预约被新预约覆盖")
        check(tokens.wake_reason2 not in latest_wake, "界面状态出现被拒绝的第二个理由")
        count_after_schedule2 = server.count()
        cancel_start = cli.record_count()
        cancel_response = cli.command("cancel_wake")
        check(cancel_response.get("ok") is True, f"cancel_wake 被拒绝：{cancel_response}")
        cli.wait_snapshot(
            cancel_start,
            6,
            "取消预约",
            lambda snap: "未预约唤醒" in str(snap.get("wake", "")) and snap.get("can_cancel") is False,
        )
        sleep_until(schedule1_started + 4.6)
        check(server.count() == count_after_schedule2, "取消后的预约仍触发模型请求")

        wait_ready(cli, cancel_start, 10, "允许一次测试前就绪")
        once_start = send_ok(cli, tokens.schedule_once)
        cli.wait_snapshot(
            once_start,
            15,
            "登记允许一次预约",
            lambda snap: snap.get("can_allow") is True and tokens.wake_once in str(snap.get("wake", "")),
        )
        wait_ready(cli, once_start, 12, "允许一次预约登记完成")
        count_after_once_ack = server.count()
        server.arm_wake(tokens.wake_once)
        allow_start = cli.record_count()
        allow_response = cli.command("allow_once")
        check(allow_response.get("ok") is True, f"allow_once 被拒绝：{allow_response}")
        cli.wait_snapshot(
            allow_start,
            5,
            "允许一次状态",
            lambda snap: "已允许一次" in str(snap.get("wake", "")),
        )
        server.wait_count(count_after_once_ack + 1, 10, "预约到期触发模型请求")
        wake_record = server.requests[count_after_once_ack]
        check(tokens.wake_once in wake_record.raw, "到期提醒未携带预约理由")
        wake_prompt = wake_record.last_user_text or fixture.message_text(fixture.request_messages(wake_record)[-1])
        check(
            ("系统提醒" in wake_prompt or "系统通知" in wake_prompt)
            and ("非用户授权" in wake_prompt or "非用户指令" in wake_prompt),
            "到期提醒未标注系统提醒与非用户授权",
        )
        check("复核" in wake_prompt, "到期提醒未要求复核")
        check("最新" in wake_prompt and "纠正" in wake_prompt, "到期提醒未要求结合最新纠正")
        check(
            any(marker in wake_prompt for marker in ("只能给出意见", "仅给出意见", "只给意见")),
            "到期提醒未限制只能给意见",
        )
        check(
            "JSON 数据" in wake_prompt and json.dumps(tokens.wake_once, ensure_ascii=False) in wake_prompt,
            "到期提醒未把理由编码为 JSON 数据",
        )
        cli.wait_snapshot(
            allow_start,
            15,
            "一次性提醒回复并消费预约",
            lambda snap: tokens.wake_reply in str(snap.get("history", ""))
            and "未预约唤醒" in str(snap.get("wake", ""))
            and snap.get("ready") is True,
        )
        time.sleep(2.4)
        check(server.count() == count_after_once_ack + 1, "一次预约触发后发生重复或自动续约")

        wait_ready(cli, allow_start, 10, "撤回授权测试前就绪")
        withdraw_started = time.monotonic()
        withdraw_start = send_ok(cli, tokens.schedule_withdraw)
        cli.wait_snapshot(
            withdraw_start,
            15,
            "登记撤回测试预约",
            lambda snap: snap.get("can_allow") is True and tokens.wake_reason3 in str(snap.get("wake", "")),
        )
        wait_ready(cli, withdraw_start, 12, "撤回测试预约登记完成")
        withdraw_allow_start = cli.record_count()
        response = cli.command("allow_once")
        check(response.get("ok") is True, f"撤回前 allow_once 失败：{response}")
        cli.wait_snapshot(
            withdraw_allow_start,
            5,
            "撤回前进入已允许",
            lambda snap: "已允许一次" in str(snap.get("wake", "")),
        )
        withdraw_message_start = send_ok(cli, tokens.withdraw_user)
        cli.wait_snapshot(
            withdraw_message_start,
            8,
            "新用户纠正撤回已允许预约",
            lambda snap: tokens.wake_reason3 in str(snap.get("wake", ""))
            and "待确认" in str(snap.get("wake", ""))
            and (
                "退回待确认" in str(snap.get("wake", ""))
                or "重新确认" in str(snap.get("wake", ""))
            ),
        )
        cli.wait_snapshot(
            withdraw_message_start,
            20,
            "撤回后的用户消息完成",
            lambda snap: tokens.withdraw_ack in str(snap.get("history", "")) and snap.get("ready") is True,
        )
        count_after_withdraw_ack = server.count()
        sleep_until(withdraw_started + 5.4)
        check(server.count() == count_after_withdraw_ack, "已撤回授权的旧预约仍自动触发")
        cleanup_cancel = cli.command("cancel_wake")
        check(cleanup_cancel.get("ok") is True, f"清理待确认预约失败：{cleanup_cancel}")

        wait_ready(cli, withdraw_message_start, 10, "关窗测试前就绪")
        closed_started = time.monotonic()
        closed_start = send_ok(cli, tokens.schedule_closed)
        cli.wait_snapshot(
            closed_start,
            15,
            "登记关窗测试预约",
            lambda snap: snap.get("can_allow") is True and tokens.wake_reason4 in str(snap.get("wake", "")),
        )
        wait_ready(cli, closed_start, 12, "关窗测试预约登记完成")
        count_before_closed_allow = server.count()
        closed_allow_start = cli.record_count()
        response = cli.command("allow_once")
        check(response.get("ok") is True, f"关窗前 allow_once 失败：{response}")
        cli.wait_snapshot(
            closed_allow_start,
            5,
            "关窗前进入已允许",
            lambda snap: "已允许一次" in str(snap.get("wake", "")),
        )
        check(time.monotonic() - closed_started < 5.0, "关窗测试操作过慢")
        cli.close_stdin()
        cli.proc.wait(timeout=10)
        fixture.wait_until(lambda: not tracker.tracked_alive(), 6, "EOF 关闭后 Pi 子进程退出")
        sleep_until(closed_started + 6.6)
        check(server.count() == count_before_closed_allow, "EOF 关闭期间到期预约被补发")

        reopened = CliProcess(exe, unrelated_cwd, env)
        clients.append(reopened)
        reopened_snapshot = reopened.wait_snapshot(
            0,
            25,
            "重开恢复历史与独立建议",
            lambda snap: snap.get("ready") is True
            and tokens.a_final in str(snap.get("history", ""))
            and tokens.b_final in str(snap.get("history", ""))
            and tokens.proposal in str(snap.get("notices", ""))
            and "历史建议" in str(snap.get("notices", "")),
        )
        time.sleep(1.0)
        check(server.count() == count_before_closed_allow, "重开自动补发预约或重放历史")
        check("未预约唤醒" in str(reopened_snapshot.get("wake", "")), "重开后残留已到期预约")
        reopened_history = str(reopened_snapshot.get("history", ""))
        for marker in (tokens.task_a, tokens.correction, tokens.task_b, tokens.withdraw_user):
            check(marker in reopened_history, f"重开后历史缺少 {marker}")
        reopened_proposals = reopened_snapshot.get("proposals", [])
        check(
            any(
                isinstance(item, dict)
                and str(item.get("id", "")).startswith("host:")
                and item.get("proposal") is True
                and tokens.proposal == item.get("title")
                for item in reopened_proposals
            ),
            "重开后历史独立建议不完整",
        )

        count_before_final_resume = server.count()
        final_resume_start = send_ok(reopened, tokens.resume_task)
        reopened.wait_snapshot(
            final_resume_start,
            20,
            "恢复后的新消息完成",
            lambda snap: tokens.resume_reply in str(snap.get("history", "")) and snap.get("ready") is True,
        )
        resume_record = server.wait_request(
            count_before_final_resume,
            8,
            "恢复后的新模型请求",
            lambda item: tokens.resume_task in item.last_user_text,
        )
        resume_users = fixture.user_message_texts(resume_record)
        required_once = [
            tokens.task_a,
            tokens.correction,
            tokens.task_b,
            tokens.withdraw_user,
            tokens.drop_task,
            tokens.reconnect_task,
            tokens.resume_task,
        ]
        for marker in required_once:
            count = sum(text.count(marker) for text in resume_users)
            check(count == 1, f"恢复请求中 {marker} 出现 {count} 次")
        check(not any(tokens.drop_chunk in text for text in resume_users), "恢复请求把本地未完成片段当已完成回复重放")
        check(not any(tokens.wake_reason4 in text for text in resume_users), "关窗到期预约重开后进入用户消息")
        check(server.count() == count_before_final_resume + 1, "恢复后单条输入产生额外请求")

        quit_start = reopened.record_count()
        quit_response = reopened.command("quit")
        check(quit_response.get("ok") is True, f"quit 响应失败：{quit_response}")
        reopened.proc.wait(timeout=10)
        fixture.wait_until(lambda: not tracker.tracked_alive(), 6, "quit 后 Pi 子进程退出")
        fixture.log("通过：流式、steer、停止、断线恢复、建议、预约与关闭不补发")

        no_model_relay = run_root / "Relay 无模型 数据"
        no_model_agent = run_root / "Pi 无模型 空配置"
        no_model_agent.mkdir(parents=True, exist_ok=True)
        check(not any(no_model_agent.iterdir()), "无模型临时配置目录非空")
        no_model_env = fixture.build_test_environment(
            base_env,
            no_model_relay,
            no_model_agent,
            run_root / "子 临时 无模型",
            workspace,
        )
        no_model_env["LOCALAPPDATA"] = str(local_app_data)
        no_model_env.pop("RELAY_MODEL", None)
        no_model_env.pop("RELAY_PI", None)
        no_model_env["PI_OFFLINE"] = "1"
        for name in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
            no_model_env[name] = "http://127.0.0.1:1"
        no_model_env["NO_PROXY"] = "127.0.0.1,localhost"
        count_before_no_model = server.count()
        no_model = CliProcess(exe, unrelated_cwd, no_model_env)
        clients.append(no_model)
        no_model_snapshot = no_model.wait_snapshot(
            0,
            20,
            "无模型启动状态",
            lambda snap: "模型：未配置" in str(snap.get("status", ""))
            and "请在 Pi 中配置模型与认证后重连" in str(snap.get("status", ""))
            and "修改了环境变量，请重开 Relay" in str(snap.get("status", ""))
            and snap.get("ready") is False,
        )
        no_model_send = no_model.command("send", text=tokens.task_a)
        check(no_model_send.get("ok") is False, "无模型时 send 应失败")
        retry_start = no_model.record_count()
        no_model_retry = no_model.command("reconnect", timeout=20)
        check(no_model_retry.get("ok") is True, f"无模型 reconnect 响应失败：{no_model_retry}")
        no_model.wait_snapshot(
            retry_start,
            20,
            "无模型重连后配置提示",
            lambda snap: "模型：未配置" in str(snap.get("status", ""))
            and "请在 Pi 中配置模型与认证后重连" in str(snap.get("status", ""))
            and snap.get("ready") is False,
        )
        check(no_model.proc.poll() is None, "无模型重连导致 CLI 退出")
        check(server.count() == count_before_no_model, "无模型场景产生模型请求")
        no_model.command("quit")
        no_model.proc.wait(timeout=10)

        missing_pi_relay = run_root / "Relay 缺失 Pi 数据"
        missing_pi_agent = run_root / "Pi 缺失 配置"
        missing_pi_agent.mkdir(parents=True, exist_ok=True)
        missing_pi_entry = run_root / "缺失 Pi 入口" / "不存在 的 Pi.exe"
        missing_pi_entry.parent.mkdir(parents=True, exist_ok=True)
        missing_pi_env = fixture.build_test_environment(
            base_env,
            missing_pi_relay,
            missing_pi_agent,
            run_root / "子 临时 缺失 Pi",
            workspace,
        )
        missing_pi_env["LOCALAPPDATA"] = str(local_app_data)
        missing_pi_env["RELAY_PI"] = str(missing_pi_entry)
        missing_pi_env["PI_OFFLINE"] = "1"
        count_before_missing_pi = server.count()
        missing_pi = CliProcess(exe, unrelated_cwd, missing_pi_env)
        clients.append(missing_pi)
        missing_pi.wait_snapshot(
            0,
            15,
            "缺失 Pi 启动状态",
            lambda snap: "模型：未连接" in str(snap.get("status", ""))
            and "无法启动 Pi" in str(snap.get("status", ""))
            and "RELAY_PI" in str(snap.get("status", "")),
        )
        missing_send = missing_pi.command("send", text=tokens.task_a)
        check(missing_send.get("ok") is False, "缺失 Pi 时 send 应失败")
        missing_retry = missing_pi.command("reconnect", timeout=15)
        check(missing_retry.get("ok") is True, f"缺失 Pi reconnect 响应失败：{missing_retry}")
        time.sleep(0.3)
        latest = missing_pi.latest_snapshot()
        status = str(latest.get("status", ""))
        for marker in ("模型：未连接", "无法启动 Pi", "RELAY_PI", str(missing_pi_entry)):
            check(marker in status, f"缺失 Pi 重连后缺少 {marker}")
        check(missing_pi.proc.poll() is None, "缺失 Pi 重连导致 CLI 退出")
        check(server.count() == count_before_missing_pi, "缺失 Pi 场景产生模型请求")
        missing_pi.command("quit")
        missing_pi.proc.wait(timeout=10)
        fixture.log("通过：无模型与缺失 Pi 的状态、错误和重连行为")

        check(not server.errors, "本地模拟端错误：" + "\n".join(server.errors)[-1000:])
        fixture.assert_tool_inventory(server.requests)
        fixture.assert_models_prompt(server.requests)
        fixture.assert_only_isolated_fixture_auth(server.requests)
        succeeded = True
        fixture.log("CLI 烟雾测试全部通过")
        if args.keep_temp:
            fixture.log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if not succeeded:
            for index, client in enumerate(clients):
                try:
                    fixture.log(f"CLI#{index} 最后快照：" + json.dumps(client.latest_snapshot(), ensure_ascii=False)[:8000])
                except Exception:
                    pass
                stderr = client.stderr_text()
                if stderr:
                    fixture.log(f"CLI#{index} stderr：" + stderr[-4000:])
            fixture.log("HTTP 请求摘要：" + json.dumps(server.snapshot(), ensure_ascii=False))
            if server.errors:
                fixture.log("模拟端错误：" + "\n".join(server.errors)[-4000:])
            fixture.log(f"临时证据保留在：{run_root}")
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
                fixture.log(note)


def main() -> int:
    repository = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description="Relay JSONL CLI 烟雾测试（仅 127.0.0.1 合成 SSE）")
    parser.add_argument(
        "exe",
        nargs="?",
        default=str(repository / "target" / "release" / "relay-cli.exe"),
        help="待验收 relay-cli.exe 路径",
    )
    parser.add_argument("--keep-temp", action="store_true", help="保留经标记的临时目录")
    parser.add_argument("--timeout", type=float, default=90.0, help="保留参数；端到端步骤各自限时")
    args = parser.parse_args()
    return run_test(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        fixture.log("已中断")
        sys.exit(130)
    except fixture.SmokeError as exc:
        fixture.log(f"失败：{exc}")
        sys.exit(1)
