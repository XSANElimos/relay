#!/usr/bin/env python3
"""Relay Windows/Pi smoke test using only a loopback synthetic provider."""

from __future__ import annotations

import argparse
import ctypes
import http.server
import json
import os
import random
import re
import shutil
import string
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import uuid
from collections import defaultdict
from dataclasses import dataclass, field
from ctypes import wintypes
from pathlib import Path
from typing import Any, Callable


MODEL_PROVIDER = "relay-local"
MODEL_ID = "relay-smoke-model"
MODEL_REF = f"{MODEL_PROVIDER}/{MODEL_ID}"
SESSION_ID = "relay-manager"
MODELS_TITLE = "管理模型的工作原则"


class SmokeError(RuntimeError):
    pass


def log(message: str) -> None:
    stamp = time.strftime("%H:%M:%S")
    print(f"[{stamp}] {message}", flush=True)


def check(condition: bool, message: str) -> None:
    if not condition:
        raise SmokeError(message)


@dataclass(frozen=True)
class Tokens:
    nonce: str
    task_a: str
    stream_a1: str
    stream_a2: str
    correction: str
    a_final: str
    task_b: str
    b_start: str
    basis: str
    impact: str
    proposal: str
    b_final: str
    draft: str
    stop_task: str
    stop_chunk: str
    drop_task: str
    drop_chunk: str
    reconnect_task: str
    reconnect_reply: str
    schedule1: str
    schedule2: str
    schedule_once: str
    schedule_withdraw: str
    schedule_closed: str
    wake_reason1: str
    wake_reason2: str
    wake_reason3: str
    wake_reason4: str
    wake_once: str
    wake_reply: str
    schedule_ack: str
    withdraw_user: str
    withdraw_ack: str
    resume_task: str
    resume_reply: str

    @classmethod
    def create(cls) -> "Tokens":
        nonce = "".join(random.SystemRandom().choice(string.ascii_lowercase) for _ in range(8))
        suffix = nonce.upper()

        def token(name: str) -> str:
            return f"RLY_{name}_{suffix}"

        return cls(
            nonce=nonce,
            task_a=token("TASK_A"),
            stream_a1=token("STREAM_A_ONE"),
            stream_a2=token("STREAM_A_TWO"),
            correction=token("CORRECT_A"),
            a_final=token("A_FINAL_AFTER_CORRECTION"),
            task_b=token("TASK_B"),
            b_start=token("B_START"),
            basis=token("SUGGEST_BASIS"),
            impact=token("SUGGEST_IMPACT"),
            proposal=token("SUGGEST_PROPOSAL"),
            b_final=token("B_FINAL"),
            draft="临时草稿_" + nonce,
            stop_task=token("STOP_TASK"),
            stop_chunk=token("STOP_PARTIAL"),
            drop_task=token("DROP_TASK"),
            drop_chunk=token("DROP_PARTIAL"),
            reconnect_task=token("RECONNECT_TASK"),
            reconnect_reply=token("RECONNECT_OK"),
            schedule1=token("SCHEDULE_KEEP_FIRST"),
            schedule2=token("SCHEDULE_NO_OVERWRITE"),
            schedule_once=token("SCHEDULE_ALLOW_ONCE"),
            schedule_withdraw=token("SCHEDULE_WITHDRAW"),
            schedule_closed=token("SCHEDULE_CLOSED"),
            wake_reason1=token("WAKE_REASON_FIRST"),
            wake_reason2=token("WAKE_REASON_SECOND"),
            wake_reason3=token("WAKE_REASON_WITHDRAWN"),
            wake_reason4=token("WAKE_REASON_CLOSED"),
            wake_once=token("WAKE_REASON_ALLOWED_ONCE"),
            wake_reply=token("WAKE_REPLY_ONCE"),
            schedule_ack=token("SCHEDULE_ACK"),
            withdraw_user=token("USER_WITHDRAW_CORRECTION"),
            withdraw_ack=token("WITHDRAW_ACK"),
            resume_task=token("RESUME_TASK"),
            resume_reply=token("RESUME_OK"),
        )


@dataclass
class RequestRecord:
    index: int
    path: str
    headers: dict[str, str]
    body: dict[str, Any]
    raw: str
    last_user_text: str
    last_role: str
    time_seen: float = field(default_factory=time.monotonic)
    finished: bool = False
    aborted: bool = False
    error: str = ""


def message_text(message: Any) -> str:
    if not isinstance(message, dict):
        return ""
    content = message.get("content")
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        parts: list[str] = []
        for block in content:
            if isinstance(block, dict):
                if isinstance(block.get("text"), str):
                    parts.append(block["text"])
                elif isinstance(block.get("content"), str):
                    parts.append(block["content"])
            elif isinstance(block, str):
                parts.append(block)
        return "\n".join(parts)
    return ""


def request_messages(record: RequestRecord) -> list[dict[str, Any]]:
    messages = record.body.get("messages")
    if not isinstance(messages, list):
        return []
    return [item for item in messages if isinstance(item, dict)]


def user_message_texts(record: RequestRecord) -> list[str]:
    return [message_text(item) for item in request_messages(record) if item.get("role") == "user"]


def wait_until(
    predicate: Callable[[], Any],
    timeout: float,
    description: str,
    interval: float = 0.05,
) -> Any:
    deadline = time.monotonic() + timeout
    last_error: Exception | None = None
    while time.monotonic() < deadline:
        try:
            value = predicate()
            if value:
                return value
        except Exception as exc:
            last_error = exc
        time.sleep(interval)
    if last_error is not None:
        raise SmokeError(f"等待超时：{description}；最后错误：{last_error}") from last_error
    raise SmokeError(f"等待超时：{description}")


class LocalPiServer:
    def __init__(self, tokens: Tokens) -> None:
        self.tokens = tokens
        self.httpd = _ThreadingHttpServer(("127.0.0.1", 0), _HttpHandler)
        self.httpd.owner = self
        self.port = int(self.httpd.server_address[1])
        self.base_url = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.httpd.serve_forever, name="relay-local-pi", daemon=True)
        self.condition = threading.Condition()
        self.requests: list[RequestRecord] = []
        self.errors: list[str] = []
        self.armed_wake: str | None = None
        self.closing = False
        self.events = {
            "a_first_sent": threading.Event(),
            "a_release": threading.Event(),
            "b_first_sent": threading.Event(),
            "b_tool_gate": threading.Event(),
            "stop_disconnected": threading.Event(),
            "drop_streaming": threading.Event(),
        }
        self.thread.start()

    def close(self) -> None:
        with self.condition:
            self.closing = True
            self.condition.notify_all()
        for event in self.events.values():
            event.set()
        try:
            self.httpd.shutdown()
        finally:
            self.httpd.server_close()
        self.thread.join(timeout=3)

    def count(self) -> int:
        with self.condition:
            return len(self.requests)

    def add_request(self, path: str, headers: dict[str, str], body: dict[str, Any]) -> RequestRecord:
        messages = body.get("messages") if isinstance(body.get("messages"), list) else []
        last_user = ""
        for message in reversed(messages):
            if isinstance(message, dict) and message.get("role") == "user":
                last_user = message_text(message)
                break
        last_role = str(messages[-1].get("role", "")) if messages and isinstance(messages[-1], dict) else ""
        raw = json.dumps(body, ensure_ascii=False)
        with self.condition:
            record = RequestRecord(
                index=len(self.requests),
                path=path,
                headers=headers,
                body=body,
                raw=raw,
                last_user_text=last_user,
                last_role=last_role,
            )
            self.requests.append(record)
            self.condition.notify_all()
            return record

    def mark_finished(self, record: RequestRecord, aborted: bool = False) -> None:
        with self.condition:
            record.finished = True
            record.aborted = aborted
            self.condition.notify_all()

    def mark_error(self, record: RequestRecord, error: str) -> None:
        with self.condition:
            record.error = error
            record.finished = True
            self.errors.append(error)
            self.condition.notify_all()

    def arm_wake(self, reason: str) -> None:
        with self.condition:
            self.armed_wake = reason
            self.condition.notify_all()

    def consume_armed_wake(self, record: RequestRecord) -> str | None:
        with self.condition:
            reason = self.armed_wake
            if reason and reason in record.raw:
                self.armed_wake = None
                self.condition.notify_all()
                return reason
        return None

    def wait_count(self, minimum: int, timeout: float, description: str) -> list[RequestRecord]:
        def ready() -> list[RequestRecord] | None:
            with self.condition:
                if len(self.requests) >= minimum:
                    return list(self.requests)
            return None

        return wait_until(ready, timeout, description, 0.03)

    def wait_request(
        self,
        start_index: int,
        timeout: float,
        description: str,
        predicate: Callable[[RequestRecord], bool] | None = None,
    ) -> RequestRecord:
        def found() -> RequestRecord | None:
            with self.condition:
                for record in self.requests[start_index:]:
                    if predicate is None or predicate(record):
                        return record
            return None

        return wait_until(found, timeout, description, 0.03)

    def wait_event(self, event_name: str, timeout: float, description: str) -> None:
        check(self.events[event_name].wait(timeout), f"等待超时：{description}")

    def wait_http_closed(self, record: RequestRecord, timeout: float, description: str) -> None:
        def finished() -> RequestRecord | None:
            with self.condition:
                return record if record.finished else None

        wait_until(finished, timeout, description, 0.03)

    def snapshot(self) -> list[dict[str, Any]]:
        with self.condition:
            return [
                {
                    "index": record.index,
                    "path": record.path,
                    "finished": record.finished,
                    "aborted": record.aborted,
                    "error": record.error,
                    "last_role": record.last_role,
                    "last_user": record.last_user_text[:160],
                }
                for record in self.requests[-12:]
            ]

    def dispatch(self, handler: "_HttpHandler", record: RequestRecord) -> None:
        tokens = self.tokens
        full = record.raw
        last_user = record.last_user_text
        last_role = record.last_role
        try:
            if last_role == "tool":
                if tokens.task_b in full and tokens.proposal in full:
                    self._send_text(handler, record, [tokens.b_final + "_1", tokens.b_final + "_2"])
                elif tokens.schedule1 in full:
                    self._send_text(handler, record, [tokens.schedule_ack + "_1"])
                elif tokens.schedule2 in full:
                    self._send_text(handler, record, [tokens.schedule_ack + "_2"])
                elif tokens.schedule_once in full:
                    self._send_text(handler, record, [tokens.schedule_ack + "_3"])
                elif tokens.schedule_withdraw in full:
                    self._send_text(handler, record, [tokens.schedule_ack + "_4"])
                elif tokens.schedule_closed in full:
                    self._send_text(handler, record, [tokens.schedule_ack + "_5"])
                else:
                    self._send_text(handler, record, [tokens.schedule_ack + "_OTHER"])
                return

            if tokens.stop_task in last_user:
                self._serve_stop(handler, record)
                return
            if tokens.drop_task in last_user:
                self._serve_drop(handler, record)
                return
            if tokens.task_a in last_user and tokens.correction not in last_user:
                self._serve_task_a(handler, record)
                return
            if tokens.correction in last_user:
                self._send_text(handler, record, [tokens.a_final + "_1", tokens.a_final + "_2"])
                return
            if tokens.task_b in last_user:
                self._serve_task_b(handler, record)
                return
            if tokens.reconnect_task in last_user:
                self._send_text(handler, record, [tokens.reconnect_reply + "_1", tokens.reconnect_reply + "_2"])
                return
            if tokens.schedule1 in last_user:
                self._serve_tool_call(handler, record, "relay_wake", {"reason": tokens.wake_reason1, "delay_seconds": 4})
                return
            if tokens.schedule2 in last_user:
                self._serve_tool_call(handler, record, "relay_wake", {"reason": tokens.wake_reason2, "delay_seconds": 1})
                return
            if tokens.schedule_once in last_user:
                self._serve_tool_call(handler, record, "relay_wake", {"reason": tokens.wake_once, "delay_seconds": 2})
                return
            if tokens.schedule_withdraw in last_user:
                self._serve_tool_call(handler, record, "relay_wake", {"reason": tokens.wake_reason3, "delay_seconds": 5})
                return
            if tokens.schedule_closed in last_user:
                self._serve_tool_call(handler, record, "relay_wake", {"reason": tokens.wake_reason4, "delay_seconds": 6})
                return
            if tokens.withdraw_user in last_user:
                self._send_text(handler, record, [tokens.withdraw_ack + "_1", tokens.withdraw_ack + "_2"])
                return
            if tokens.resume_task in last_user:
                self._send_text(handler, record, [tokens.resume_reply + "_1", tokens.resume_reply + "_2"])
                return

            armed_reason = self.consume_armed_wake(record)
            if armed_reason is not None:
                check(
                    any(marker in full for marker in ("系统提醒", "系统通知"))
                    and any(marker in full for marker in ("非用户授权", "非用户指令", "不是用户授权")),
                    "唤醒消息未明确标注为系统提醒且非用户授权",
                )
                check("复核" in full, "唤醒消息未要求复核")
                check(any(marker in full for marker in ("最新纠正", "最新指令", "纠正")), "唤醒消息未要求结合最新纠正")
                check(any(marker in full for marker in ("只能给出意见", "仅给出意见", "只给意见")), "唤醒消息未限制只能给出意见")
                check(armed_reason in full, "唤醒消息未把预约理由作为数据携带")
                self._send_text(handler, record, [tokens.wake_reply + "_1", tokens.wake_reply + "_2"])
                return

            self._send_text(handler, record, ["UNEXPECTED_LOCAL_REQUEST_" + tokens.nonce])
        except Exception as exc:
            detail = f"请求 #{record.index} 处理失败：{exc}\n{traceback.format_exc()}"
            self.mark_error(record, detail)
            try:
                handler._write_sse(record, b"data: [DONE]\n\n")
            except Exception:
                pass

    def _send_text(self, handler: "_HttpHandler", record: RequestRecord, chunks: list[str]) -> None:
        if not handler._write_sse(record, _sse_start(record)):
            return
        for text in chunks:
            if self.closing:
                return
            if not handler._write_sse(record, _sse_content(record, text)):
                return
            time.sleep(0.03)
        if handler._write_sse(record, _sse_finish(record, "stop")):
            handler._write_sse(record, b"data: [DONE]\n\n")
        self.mark_finished(record, aborted=record.aborted)

    def _serve_task_a(self, handler: "_HttpHandler", record: RequestRecord) -> None:
        tokens = self.tokens
        if not handler._write_sse(record, _sse_start(record)):
            return
        if not handler._write_sse(record, _sse_content(record, tokens.stream_a1)):
            return
        self.events["a_first_sent"].set()
        deadline = time.monotonic() + 30
        while not self.closing and time.monotonic() < deadline and not self.events["a_release"].is_set():
            time.sleep(0.02)
        if self.closing:
            return
        check(self.events["a_release"].is_set(), "模拟端等待 A 放行超时")
        if not handler._write_sse(record, _sse_content(record, "_" + tokens.stream_a2)):
            return
        if handler._write_sse(record, _sse_finish(record, "stop")):
            handler._write_sse(record, b"data: [DONE]\n\n")
        self.mark_finished(record, aborted=record.aborted)

    def _serve_task_b(self, handler: "_HttpHandler", record: RequestRecord) -> None:
        tokens = self.tokens
        if not handler._write_sse(record, _sse_start(record)):
            return
        if not handler._write_sse(record, _sse_content(record, tokens.b_start)):
            return
        self.events["b_first_sent"].set()
        deadline = time.monotonic() + 30
        while not self.closing and time.monotonic() < deadline and not self.events["b_tool_gate"].is_set():
            time.sleep(0.02)
        if self.closing:
            return
        check(self.events["b_tool_gate"].is_set(), "模拟端等待 B 工具调用放行超时")
        arguments = {"basis": tokens.basis, "impact": tokens.impact, "proposal": tokens.proposal}
        if not handler._write_sse(record, _sse_tool_call(record, "relay_suggest", arguments, "call_suggest_" + tokens.nonce)):
            return
        if handler._write_sse(record, _sse_finish(record, "tool_calls")):
            handler._write_sse(record, b"data: [DONE]\n\n")
        self.mark_finished(record, aborted=record.aborted)

    def _serve_tool_call(
        self,
        handler: "_HttpHandler",
        record: RequestRecord,
        tool_name: str,
        arguments: dict[str, Any],
    ) -> None:
        call_id = f"call_{tool_name}_{record.index}_{self.tokens.nonce}"
        if not handler._write_sse(record, _sse_start(record)):
            return
        if not handler._write_sse(record, _sse_tool_call(record, tool_name, arguments, call_id)):
            return
        if handler._write_sse(record, _sse_finish(record, "tool_calls")):
            handler._write_sse(record, b"data: [DONE]\n\n")
        self.mark_finished(record, aborted=record.aborted)

    def _serve_stop(self, handler: "_HttpHandler", record: RequestRecord) -> None:
        tokens = self.tokens
        if not handler._write_sse(record, _sse_start(record)):
            return
        if not handler._write_sse(record, _sse_content(record, tokens.stop_chunk)):
            return
        deadline = time.monotonic() + 25
        while not self.closing and time.monotonic() < deadline:
            try:
                handler.wfile.write(b": relay keepalive\n\n")
                handler.wfile.flush()
            except OSError:
                self.mark_finished(record, aborted=True)
                self.events["stop_disconnected"].set()
                return
            time.sleep(0.1)
        self.mark_finished(record, aborted=False)

    def _serve_drop(self, handler: "_HttpHandler", record: RequestRecord) -> None:
        tokens = self.tokens
        if not handler._write_sse(record, _sse_start(record)):
            return
        if not handler._write_sse(record, _sse_content(record, tokens.drop_chunk)):
            return
        self.events["drop_streaming"].set()
        deadline = time.monotonic() + 25
        while not self.closing and time.monotonic() < deadline:
            try:
                handler.wfile.write(b": relay drop keepalive\n\n")
                handler.wfile.flush()
            except OSError:
                self.mark_finished(record, aborted=True)
                return
            time.sleep(0.1)
        self.mark_finished(record, aborted=False)


class _ThreadingHttpServer(http.server.ThreadingHTTPServer):
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, address: tuple[str, int], handler: type[http.server.BaseHTTPRequestHandler]) -> None:
        self.owner: LocalPiServer | None = None
        super().__init__(address, handler)


def _chat_chunk(record: RequestRecord, delta: dict[str, Any] | None, finish_reason: str | None) -> bytes:
    payload = {
        "id": f"chatcmpl-relay-{record.index}",
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": MODEL_ID,
        "choices": [{"index": 0, "delta": delta or {}, "finish_reason": finish_reason}],
    }
    data = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return b"data: " + data + b"\n\n"


def _sse_start(record: RequestRecord) -> bytes:
    return _chat_chunk(record, {"role": "assistant", "content": ""}, None)


def _sse_content(record: RequestRecord, text: str) -> bytes:
    return _chat_chunk(record, {"content": text}, None)


def _sse_finish(record: RequestRecord, reason: str) -> bytes:
    data = _chat_chunk(record, {}, reason)
    stream_options = record.body.get("stream_options")
    usage_seen = isinstance(stream_options, dict) and bool(stream_options.get("include_usage"))
    if not usage_seen:
        return data
    usage = {
        "id": f"chatcmpl-relay-{record.index}",
        "object": "chat.completion.chunk",
        "created": int(time.time()),
        "model": MODEL_ID,
        "choices": [],
        "usage": {"prompt_tokens": 32, "completion_tokens": 8, "total_tokens": 40},
    }
    encoded = json.dumps(usage, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return data + b"data: " + encoded + b"\n\n"


def _sse_tool_call(
    record: RequestRecord,
    tool_name: str,
    arguments: dict[str, Any],
    call_id: str,
) -> bytes:
    encoded_args = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
    cut = max(1, len(encoded_args) // 2)
    first = _chat_chunk(
        record,
        {
            "tool_calls": [
                {
                    "index": 0,
                    "id": call_id,
                    "type": "function",
                    "function": {"name": tool_name, "arguments": "", },
                }
            ]
        },
        None,
    )
    second = _chat_chunk(
        record,
        {"tool_calls": [{"index": 0, "function": {"arguments": encoded_args[:cut]}}]},
        None,
    )
    third = _chat_chunk(
        record,
        {"tool_calls": [{"index": 0, "function": {"arguments": encoded_args[cut:]}}]},
        None,
    )
    return first + second + third


class _HttpHandler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, _format: str, *_args: Any) -> None:
        return

    @property
    def owner(self) -> LocalPiServer:
        owner = self.server.owner  # type: ignore[attr-defined]
        if owner is None:
            raise RuntimeError("LocalPiServer 未绑定")
        return owner

    def do_GET(self) -> None:
        if self.path.rstrip("/").endswith("/models"):
            payload = json.dumps(
                {"object": "list", "data": [{"id": MODEL_ID, "object": "model"}]},
                separators=(",", ":"),
            ).encode("utf-8")
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(payload)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(payload)
        else:
            self.send_error(404)
        self.close_connection = True

    def do_POST(self) -> None:
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = 0
        raw = self.rfile.read(length)
        try:
            body = json.loads(raw.decode("utf-8")) if raw else {}
        except Exception as exc:
            self.send_error(400, f"invalid json: {exc}")
            return
        headers = {key.lower(): value for key, value in self.headers.items()}
        record = self.owner.add_request(self.path, headers, body)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream; charset=utf-8")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.close_connection = True
        try:
            self.wfile.flush()
        except OSError:
            record.aborted = True
            return
        self.owner.dispatch(self, record)

    def _write_sse(self, record: RequestRecord, payload: bytes) -> bool:
        try:
            self.wfile.write(payload)
            self.wfile.flush()
            return True
        except OSError:
            with self.owner.condition:
                record.aborted = True
                self.owner.condition.notify_all()
            return False


def write_models_config(agent_dir: Path, base_url: str) -> Path:
    agent_dir.mkdir(parents=True, exist_ok=True)
    config = {
        "providers": {
            MODEL_PROVIDER: {
                "name": "Relay Loopback Fixture",
                "baseUrl": base_url + "/v1",
                "api": "openai-completions",
                "apiKey": "loopback-only-fixture",
                "authHeader": False,
                "models": [
                    {
                        "id": MODEL_ID,
                        "name": "Relay Loopback Smoke Model",
                        "reasoning": False,
                        "input": ["text"],
                        "contextWindow": 32768,
                        "maxTokens": 2048,
                        "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0},
                    }
                ],
            }
        }
    }
    path = agent_dir / "models.json"
    path.write_text(json.dumps(config, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


def sanitized_environment() -> dict[str, str]:
    env = dict(os.environ)
    removable_suffixes = (
        "_API_KEY",
        "_APIKEY",
        "_AUTH_TOKEN",
        "_OAUTH_TOKEN",
        "_ACCESS_TOKEN",
        "_CLIENT_SECRET",
    )
    removable_prefixes = (
        "ANTHROPIC_",
        "OPENAI_",
        "AZURE_",
        "AWS_",
        "GEMINI_",
        "GOOGLE_",
        "GROQ_",
        "DEEPSEEK_",
        "OPENROUTER_",
        "MISTRAL_",
        "XAI_",
        "TOGETHER_",
        "FIREWORKS_",
        "CEREBRAS_",
        "NVIDIA_",
        "MINIMAX_",
        "MOONSHOT_",
        "ZAI_",
        "QWEN_",
        "XIAOMI_",
        "META_",
        "OPENCODE_",
        "KIMI_",
        "CLOUDFLARE_",
    )
    exact_removals = {
        "PI_CODING_AGENT_DIR",
        "PI_CODING_AGENT_SESSION_DIR",
        "PI_OFFLINE",
        "PI_PACKAGE_DIR",
        "PI_SHARE_VIEWER_URL",
        "RELAY_HOME",
        "RELAY_MODEL",
        "NODE_OPTIONS",
        "NODE_PATH",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
    }
    for key in list(env):
        upper = key.upper()
        if upper in exact_removals or upper.endswith(removable_suffixes) or upper.startswith(removable_prefixes):
            env.pop(key, None)
            continue
        if any(word in upper for word in ("SECRET", "PASSWORD", "CREDENTIAL")):
            env.pop(key, None)
    node_dir = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "nodejs"
    npm_dir = Path(os.environ.get("APPDATA", "")) / "npm"
    path_parts = [part for part in (node_dir, npm_dir) if part.exists()]
    current_path = env.get("PATH", "")
    env["PATH"] = os.pathsep.join([str(part) for part in path_parts] + ([current_path] if current_path else []))
    return env


def build_test_environment(
    base: dict[str, str],
    relay_root: Path,
    agent_dir: Path,
    child_temp: Path,
) -> dict[str, str]:
    env = dict(base)
    child_temp.mkdir(parents=True, exist_ok=True)
    env["RELAY_HOME"] = str(relay_root)
    env["PI_CODING_AGENT_DIR"] = str(agent_dir)
    env["RELAY_MODEL"] = MODEL_REF
    env["TEMP"] = str(child_temp)
    env["TMP"] = str(child_temp)
    return env


def locate_pi(base_env: dict[str, str]) -> tuple[Path, Path, str]:
    node = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "nodejs" / "node.exe"
    if not node.exists():
        found = shutil.which("node")
        check(found is not None, "找不到 node.exe")
        node = Path(found)
    cli = (
        Path(os.environ.get("APPDATA", ""))
        / "npm"
        / "node_modules"
        / "@earendil-works"
        / "pi-coding-agent"
        / "dist"
        / "bundle"
        / "cli.js"
    )
    check(cli.exists(), f"找不到 Pi CLI：{cli}")
    probe = subprocess.run(
        [str(node), str(cli), "--version"],
        env=base_env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        timeout=20,
    )
    version = (probe.stdout or probe.stderr).strip().splitlines()[-1] if (probe.stdout or probe.stderr).strip() else ""
    check(probe.returncode == 0, f"Pi --version 失败：{probe.stderr.strip()}")
    check("1.10.0" in version, f"需要 Pi 1.10.0，实际为：{version}")
    return node, cli, version


def mark_owned_temp_root(root: Path, run_id: str) -> None:
    marker = {
        "owner": "tests/pi_smoke.py",
        "run_id": run_id,
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    (root / ".relay-smoke-owned.json").write_text(json.dumps(marker, indent=2), encoding="utf-8")


def create_temp_root(run_id: str) -> Path:
    root = Path(tempfile.mkdtemp(prefix="Relay Smoke 烟雾 "))
    mark_owned_temp_root(root, run_id)
    return root


class _ShFileOpStructW(ctypes.Structure):
    _fields_ = [
        ("hwnd", ctypes.c_void_p),
        ("wFunc", ctypes.c_uint),
        ("pFrom", ctypes.c_wchar_p),
        ("pTo", ctypes.c_wchar_p),
        ("fFlags", ctypes.c_ushort),
        ("fAnyOperationsAborted", ctypes.c_int),
        ("hNameMappings", ctypes.c_void_p),
        ("lpszProgressTitle", ctypes.c_wchar_p),
    ]


def recycle_owned_temp(root: Path, run_id: str) -> str:
    marker_path = root / ".relay-smoke-owned.json"
    if not marker_path.exists():
        return f"未回收：缺少归属标记 {root}"
    try:
        marker = json.loads(marker_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return f"未回收：归属标记不可读 {root} ({exc})"
    if marker.get("run_id") != run_id or marker.get("owner") != "tests/pi_smoke.py":
        return f"未回收：归属标记不匹配 {root}"
    if not root.resolve().parent == Path(tempfile.gettempdir()).resolve():
        return f"未回收：不在系统临时目录 {root}"
    shell32 = ctypes.windll.shell32
    shell32.SHFileOperationW.argtypes = [ctypes.POINTER(_ShFileOpStructW)]
    shell32.SHFileOperationW.restype = ctypes.c_int
    operation = _ShFileOpStructW()
    operation.wFunc = 3
    source_text = str(root.resolve())
    source_buffer = ctypes.create_unicode_buffer(len(source_text) + 2)
    source_buffer[: len(source_text)] = source_text
    operation.pFrom = ctypes.cast(source_buffer, ctypes.c_wchar_p)
    operation.fFlags = 0x0004 | 0x0010 | 0x0040 | 0x0400
    result = 1
    for _ in range(4):
        operation.fAnyOperationsAborted = 0
        result = shell32.SHFileOperationW(ctypes.byref(operation))
        if result == 0 and not root.exists():
            return ""
        time.sleep(0.25)
    return f"未回收：SHFileOperationW={result}，残留于 {root}"


HWND = wintypes.HWND
UINT = wintypes.UINT
WPARAM = ctypes.c_size_t
LPARAM = ctypes.c_ssize_t
LRESULT = ctypes.c_ssize_t
DWORD_PTR = ctypes.c_size_t
WNDENUMPROC = ctypes.WINFUNCTYPE(wintypes.BOOL, HWND, LPARAM)

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll", use_last_error=True)

user32.SendMessageTimeoutW.argtypes = [
    HWND,
    UINT,
    WPARAM,
    LPARAM,
    UINT,
    UINT,
    ctypes.POINTER(DWORD_PTR),
]
user32.SendMessageTimeoutW.restype = LRESULT
user32.GetDlgItem.argtypes = [HWND, ctypes.c_int]
user32.GetDlgItem.restype = HWND
user32.GetDlgCtrlID.argtypes = [HWND]
user32.GetDlgCtrlID.restype = ctypes.c_int
user32.EnumWindows.argtypes = [WNDENUMPROC, LPARAM]
user32.EnumWindows.restype = wintypes.BOOL
user32.EnumChildWindows.argtypes = [HWND, WNDENUMPROC, LPARAM]
user32.EnumChildWindows.restype = wintypes.BOOL
user32.GetWindowThreadProcessId.argtypes = [HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.GetWindowTextLengthW.argtypes = [HWND]
user32.GetWindowTextLengthW.restype = ctypes.c_int
user32.GetWindowTextW.argtypes = [HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetWindowTextW.restype = ctypes.c_int
user32.GetClassNameW.argtypes = [HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetClassNameW.restype = ctypes.c_int
user32.IsWindow.argtypes = [HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.IsWindowEnabled.argtypes = [HWND]
user32.IsWindowEnabled.restype = wintypes.BOOL
user32.ShowWindow.argtypes = [HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL

kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.CloseHandle.restype = wintypes.BOOL
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
kernel32.TerminateProcess.restype = wintypes.BOOL
kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
kernel32.WaitForSingleObject.restype = wintypes.DWORD
kernel32.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
kernel32.LocalFree.argtypes = [ctypes.c_void_p]
kernel32.LocalFree.restype = ctypes.c_void_p


class _FILETIME(ctypes.Structure):
    _fields_ = [("dwLowDateTime", wintypes.DWORD), ("dwHighDateTime", wintypes.DWORD)]


class _PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [
        ("dwSize", wintypes.DWORD),
        ("cntUsage", wintypes.DWORD),
        ("th32ProcessID", wintypes.DWORD),
        ("th32DefaultHeapID", ctypes.c_size_t),
        ("th32ModuleID", wintypes.DWORD),
        ("cntThreads", wintypes.DWORD),
        ("th32ParentProcessID", wintypes.DWORD),
        ("pcPriClassBase", wintypes.LONG),
        ("dwFlags", wintypes.DWORD),
        ("szExeFile", wintypes.WCHAR * 260),
    ]


kernel32.Process32FirstW.argtypes = [wintypes.HANDLE, ctypes.POINTER(_PROCESSENTRY32W)]
kernel32.Process32FirstW.restype = wintypes.BOOL
kernel32.Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(_PROCESSENTRY32W)]
kernel32.Process32NextW.restype = wintypes.BOOL
kernel32.GetProcessTimes.argtypes = [
    wintypes.HANDLE,
    ctypes.POINTER(_FILETIME),
    ctypes.POINTER(_FILETIME),
    ctypes.POINTER(_FILETIME),
    ctypes.POINTER(_FILETIME),
]
kernel32.GetProcessTimes.restype = wintypes.BOOL
kernel32.GetExitCodeProcess.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
kernel32.GetExitCodeProcess.restype = wintypes.BOOL


class _UNICODE_STRING(ctypes.Structure):
    _fields_ = [
        ("Length", wintypes.USHORT),
        ("MaximumLength", wintypes.USHORT),
        ("Buffer", ctypes.c_void_p),
    ]


ntdll.NtQueryInformationProcess.argtypes = [
    wintypes.HANDLE,
    ctypes.c_ulong,
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.POINTER(ctypes.c_ulong),
]
ntdll.NtQueryInformationProcess.restype = ctypes.c_long
shell32.CommandLineToArgvW.argtypes = [wintypes.LPCWSTR, ctypes.POINTER(ctypes.c_int)]
shell32.CommandLineToArgvW.restype = ctypes.POINTER(wintypes.LPWSTR)

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
PROCESS_TERMINATE = 0x0001
SYNCHRONIZE = 0x00100000
SMTO_BLOCK = 0x0001
SMTO_ABORTIFHUNG = 0x0002
WM_SETTEXT = 0x000C
WM_GETTEXT = 0x000D
WM_GETTEXTLENGTH = 0x000E
WM_CLOSE = 0x0010
WM_COMMAND = 0x0111
BN_CLICKED = 0
BM_CLICK = 0x00F5
LB_GETTEXT = 0x0189
LB_GETTEXTLEN = 0x018A
LB_GETCOUNT = 0x018B


def smto(hwnd: HWND, message: UINT, wparam: int = 0, lparam: int = 0, timeout_ms: int = 3000) -> int:
    result = DWORD_PTR()
    ok = user32.SendMessageTimeoutW(
        hwnd,
        message,
        WPARAM(wparam),
        LPARAM(lparam),
        SMTO_ABORTIFHUNG | SMTO_BLOCK,
        timeout_ms,
        ctypes.byref(result),
    )
    if not ok:
        raise SmokeError(f"SendMessageTimeoutW 超时或失败：message=0x{message:04x}, error={ctypes.get_last_error()}")
    return int(result.value)


def handle_value(handle: Any) -> int:
    if isinstance(handle, ctypes.c_void_p):
        return int(handle.value or 0)
    if handle is None:
        return 0
    return int(handle)


def top_window_title(hwnd: HWND) -> str:
    length = int(user32.GetWindowTextLengthW(hwnd))
    if length <= 0:
        return ""
    buffer = ctypes.create_unicode_buffer(length + 2)
    copied = int(user32.GetWindowTextW(hwnd, buffer, len(buffer)))
    return buffer.value[:copied]


def window_class(hwnd: HWND) -> str:
    buffer = ctypes.create_unicode_buffer(128)
    copied = int(user32.GetClassNameW(hwnd, buffer, len(buffer)))
    return buffer.value[:copied]


def top_windows_for_pid(pid: int) -> list[HWND]:
    handles: list[HWND] = []

    @WNDENUMPROC
    def callback(hwnd: HWND, _lparam: int) -> bool:
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if int(owner.value) == pid:
            handles.append(hwnd)
        return True

    user32.EnumWindows(callback, 0)
    return handles


def find_control(window: HWND, control_id: int) -> HWND | None:
    direct = user32.GetDlgItem(window, control_id)
    if direct:
        return direct
    found: list[HWND] = []

    @WNDENUMPROC
    def callback(child: HWND, _lparam: int) -> bool:
        if int(user32.GetDlgCtrlID(child)) == control_id:
            found.append(child)
            return False
        return True

    user32.EnumChildWindows(window, callback, 0)
    return found[0] if found else None


def read_control_text(control: HWND) -> str:
    class_name = window_class(control).lower()
    if "listbox" in class_name:
        count = smto(control, LB_GETCOUNT)
        lines: list[str] = []
        for index in range(max(0, count)):
            length = smto(control, LB_GETTEXTLEN, index)
            if length <= 0:
                lines.append("")
                continue
            buffer = ctypes.create_unicode_buffer(length + 2)
            smto(control, LB_GETTEXT, index, ctypes.addressof(buffer))
            lines.append(buffer.value)
        return "\n".join(lines)
    length = smto(control, WM_GETTEXTLENGTH)
    if length <= 0:
        return ""
    buffer = ctypes.create_unicode_buffer(length + 2)
    copied = smto(control, WM_GETTEXT, length + 1, ctypes.addressof(buffer))
    return buffer.value[:copied]


class RelayWindow:
    def __init__(self, hwnd: HWND) -> None:
        self.hwnd = hwnd
        self.controls: dict[int, HWND] = {}
        user32.ShowWindow(self.hwnd, 0)

    def control(self, control_id: int) -> HWND:
        cached = self.controls.get(control_id)
        if cached and user32.IsWindow(cached):
            return cached
        found = find_control(self.hwnd, control_id)
        check(found is not None, f"找不到 Win32 控件 ID {control_id}")
        self.controls[control_id] = found
        return found

    def text(self, control_id: int) -> str:
        return read_control_text(self.control(control_id))

    def set_text(self, control_id: int, text: str) -> None:
        buffer = ctypes.create_unicode_buffer(text)
        result = smto(self.control(control_id), WM_SETTEXT, 0, ctypes.addressof(buffer), 5000)
        check(result != 0, f"设置控件 {control_id} 文本失败")

    def click(self, control_id: int, timeout_ms: int = 8000) -> None:
        check(self.enabled(control_id), f"控件 {control_id} 当前已禁用，不能点击")
        control = self.control(control_id)
        smto(
            self.hwnd,
            WM_COMMAND,
            control_id | (BN_CLICKED << 16),
            handle_value(control),
            timeout_ms,
        )

    def enabled(self, control_id: int) -> bool:
        return bool(user32.IsWindowEnabled(self.control(control_id)))

    def wait_for_text(
        self,
        control_ids: tuple[int, ...],
        needle: str,
        timeout: float,
        description: str,
    ) -> str:
        def found() -> str | None:
            combined = "\n".join(self.text(control_id) for control_id in control_ids)
            return combined if needle in combined else None

        return wait_until(found, timeout, description, 0.06)

    def close(self) -> None:
        smto(self.hwnd, WM_CLOSE, 0, 0, 5000)

    def snapshot(self) -> dict[str, Any]:
        result: dict[str, Any] = {}
        for control_id in range(101, 111):
            try:
                value = self.text(control_id)
                result[str(control_id)] = value[-2500:]
            except Exception as exc:
                result[str(control_id)] = f"<读取失败：{exc}>"
        return result


@dataclass
class ProcessInfo:
    pid: int
    ppid: int
    exe: str
    creation: int | None


def process_snapshot() -> list[tuple[int, int, str]]:
    handle = kernel32.CreateToolhelp32Snapshot(0x00000002, 0)
    invalid = ctypes.c_void_p(-1).value
    check(bool(handle) and handle != invalid, "CreateToolhelp32Snapshot 失败")
    rows: list[tuple[int, int, str]] = []
    try:
        entry = _PROCESSENTRY32W()
        entry.dwSize = ctypes.sizeof(_PROCESSENTRY32W)
        ok = kernel32.Process32FirstW(handle, ctypes.byref(entry))
        while ok:
            rows.append((int(entry.th32ProcessID), int(entry.th32ParentProcessID), str(entry.szExeFile)))
            ok = kernel32.Process32NextW(handle, ctypes.byref(entry))
    finally:
        kernel32.CloseHandle(handle)
    return rows


def process_creation_time(pid: int) -> int | None:
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return None
    try:
        exit_code = wintypes.DWORD()
        if not kernel32.GetExitCodeProcess(handle, ctypes.byref(exit_code)):
            return None
        if int(exit_code.value) != 259:
            return None
        creation = _FILETIME()
        exit_time = _FILETIME()
        kernel_time = _FILETIME()
        user_time = _FILETIME()
        ok = kernel32.GetProcessTimes(
            handle,
            ctypes.byref(creation),
            ctypes.byref(exit_time),
            ctypes.byref(kernel_time),
            ctypes.byref(user_time),
        )
        if not ok:
            return None
        return (int(creation.dwHighDateTime) << 32) | int(creation.dwLowDateTime)
    finally:
        kernel32.CloseHandle(handle)


def get_process_command_line(pid: int) -> str:
    handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        return ""
    try:
        size = 65536
        buffer = ctypes.create_string_buffer(size)
        returned = ctypes.c_ulong()
        status = ntdll.NtQueryInformationProcess(
            handle,
            60,
            buffer,
            size,
            ctypes.byref(returned),
        )
        if status != 0:
            return ""
        value = _UNICODE_STRING.from_buffer(buffer)
        if not value.Buffer or value.Length == 0:
            return ""
        return ctypes.wstring_at(value.Buffer, int(value.Length) // 2)
    finally:
        kernel32.CloseHandle(handle)


def split_windows_command_line(command_line: str) -> list[str]:
    if not command_line:
        return []
    argc = ctypes.c_int()
    argv = shell32.CommandLineToArgvW(command_line, ctypes.byref(argc))
    if not argv:
        return []
    try:
        return [argv[index] for index in range(max(0, argc.value))]
    finally:
        kernel32.LocalFree(ctypes.cast(argv, ctypes.c_void_p))


def is_created_process_alive(pid: int, creation: int | None) -> bool:
    if creation is None:
        return False
    return process_creation_time(pid) == creation


def terminate_created_process(pid: int, creation: int | None) -> bool:
    if creation is None or process_creation_time(pid) != creation:
        return False
    handle = kernel32.OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, False, pid)
    if not handle:
        return False
    try:
        terminated = bool(kernel32.TerminateProcess(handle, 1))
        kernel32.WaitForSingleObject(handle, 4000)
        return terminated
    finally:
        kernel32.CloseHandle(handle)


class ProcessTracker:
    def __init__(self) -> None:
        self.tracked: dict[int, int | None] = {}
        self.tracked_exe: dict[int, str] = {}

    def refresh(self, root_pid: int) -> list[ProcessInfo]:
        rows = process_snapshot()
        children: dict[int, list[tuple[int, int, str]]] = defaultdict(list)
        for pid, ppid, exe in rows:
            children[ppid].append((pid, ppid, exe))
        queue = [root_pid]
        seen = {root_pid}
        descendants: list[tuple[int, int, str]] = []
        while queue:
            parent = queue.pop(0)
            for item in children.get(parent, []):
                pid = item[0]
                if pid in seen:
                    continue
                seen.add(pid)
                queue.append(pid)
                descendants.append(item)
        result: list[ProcessInfo] = []
        for pid, ppid, exe in descendants:
            if pid == os.getpid():
                continue
            if pid not in self.tracked:
                self.tracked[pid] = process_creation_time(pid)
                self.tracked_exe[pid] = exe
            result.append(ProcessInfo(pid, ppid, exe, self.tracked[pid]))
        return result

    def pi_children(self, root_pid: int) -> list[tuple[ProcessInfo, str, list[str]]]:
        found: list[tuple[ProcessInfo, str, list[str]]] = []
        for info in self.refresh(root_pid):
            if info.exe.lower() != "node.exe":
                continue
            command_line = get_process_command_line(info.pid)
            if "pi-coding-agent" not in command_line and "cli.js" not in command_line.lower():
                continue
            found.append((info, command_line, split_windows_command_line(command_line)))
        return found

    def alive(self, info: ProcessInfo) -> bool:
        return is_created_process_alive(info.pid, info.creation)

    def tracked_alive(self) -> list[tuple[int, str, int | None]]:
        return [
            (pid, self.tracked_exe.get(pid, ""), creation)
            for pid, creation in list(self.tracked.items())
            if is_created_process_alive(pid, creation)
        ]

    def terminate(self, info: ProcessInfo) -> bool:
        return terminate_created_process(info.pid, info.creation)

    def terminate_all_tracked(self) -> None:
        for pid, _exe, creation in self.tracked_alive():
            terminate_created_process(pid, creation)


def build_pi_arguments(
    cli: Path,
    session_dir: Path,
    extension_path: Path,
    models_text: str,
) -> list[str]:
    return [
        str(cli),
        "--mode",
        "rpc",
        "--session-id",
        SESSION_ID,
        "--session-dir",
        str(session_dir),
        "--no-extensions",
        "-e",
        str(extension_path),
        "--no-mcp",
        "--no-skills",
        "--no-context-files",
        "--no-prompt-templates",
        "--tools",
        "relay_present,relay_suggest,relay_wake",
        "--append-system-prompt",
        models_text,
        "--offline",
        "--model",
        MODEL_REF,
    ]


PREFLIGHT_EXTENSION = r'''
import { Type } from "typebox";
import type { ExtensionAPI } from "@earendil-works/pi-coding-agent";

export default function (pi: ExtensionAPI) {
  pi.registerTool({
    name: "relay_present",
    label: "Relay Present",
    description: "Present a complete model-owned workbench view.",
    parameters: Type.Object({
      view: Type.Object({
        position: Type.Optional(Type.String()),
        placeholder: Type.Optional(Type.String()),
        nodes: Type.Array(Type.Any()),
      }),
    }),
    async execute(_id, params) {
      return {
        content: [{ type: "text", text: JSON.stringify(params) }],
        details: { view: params.view },
      };
    },
  });
  pi.registerTool({
    name: "relay_suggest",
    label: "Relay Suggest",
    description: "Record a non-binding suggestion.",
    parameters: Type.Object({
      basis: Type.String(),
      impact: Type.String(),
      proposal: Type.String(),
    }),
    async execute(_id, params) {
      return {
        content: [{ type: "text", text: JSON.stringify(params) }],
        details: { basis: params.basis, impact: params.impact, proposal: params.proposal },
      };
    },
  });
  pi.registerTool({
    name: "relay_wake",
    label: "Relay Wake",
    description: "Request one user-approved review.",
    parameters: Type.Object({
      reason: Type.String(),
      delay_seconds: Type.Number(),
    }),
    async execute(_id, params) {
      return {
        content: [{ type: "text", text: JSON.stringify(params) }],
        details: { reason: params.reason, delay_seconds: params.delay_seconds },
      };
    },
  });
}
'''.strip()


class PiRpcProcess:
    def __init__(self, node: Path, args: list[str], cwd: Path, env: dict[str, str]) -> None:
        cwd.mkdir(parents=True, exist_ok=True)
        self.proc = subprocess.Popen(
            [str(node), *args],
            cwd=str(cwd),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            bufsize=0,
        )
        self.condition = threading.Condition()
        self.records: list[dict[str, Any]] = []
        self.stderr_chunks: list[bytes] = []
        self.write_lock = threading.Lock()
        self.next_id = 0
        self.reader = threading.Thread(target=self._read_stdout, name="pi-rpc-stdout", daemon=True)
        self.stderr_reader = threading.Thread(target=self._read_stderr, name="pi-rpc-stderr", daemon=True)
        self.reader.start()
        self.stderr_reader.start()

    def _read_stdout(self) -> None:
        check(self.proc.stdout is not None, "Pi stdout 未建立")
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
                record = {"type": "_bad_json", "error": str(exc), "raw": line.decode("utf-8", "replace")}
            with self.condition:
                self.records.append(record)
                self.condition.notify_all()

    def _read_stderr(self) -> None:
        check(self.proc.stderr is not None, "Pi stderr 未建立")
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

    def send(self, payload: dict[str, Any]) -> None:
        check(self.proc.stdin is not None, "Pi stdin 未建立")
        encoded = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8") + b"\n"
        with self.write_lock:
            self.proc.stdin.write(encoded)
            self.proc.stdin.flush()

    def command(self, command: str, timeout: float = 15, **fields: Any) -> dict[str, Any]:
        self.next_id += 1
        command_id = f"smoke-{self.next_id}"
        payload = {"id": command_id, "type": command, **fields}
        self.send(payload)

        def response() -> dict[str, Any] | None:
            with self.condition:
                for record in self.records:
                    if record.get("type") == "response" and record.get("id") == command_id:
                        return record
                if self.proc.poll() is not None:
                    raise SmokeError(
                        f"Pi 已提前退出（code={self.proc.returncode}），等待 {command} 响应失败；stderr:\n{self.stderr_text()}"
                    )
            return None

        record = wait_until(response, timeout, f"Pi RPC 响应 {command}")
        check(record.get("success") is True, f"Pi RPC {command} 失败：{record}")
        return record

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
                    raise SmokeError(
                        f"Pi 已提前退出（code={self.proc.returncode}），等待 {description} 失败；stderr:\n{self.stderr_text()}"
                    )
            return None

        return wait_until(found, timeout, description, 0.02)

    def close(self, timeout: float = 8) -> None:
        if self.proc.poll() is None:
            if self.proc.stdin is not None:
                try:
                    self.proc.stdin.close()
                except OSError:
                    pass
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


def copy_extension_for_preflight(repo_root: Path, run_root: Path, explicit: str | None) -> tuple[Path, bool]:
    if explicit:
        source = Path(explicit)
        check(source.exists(), f"预检扩展不存在：{source}")
        use_product = True
    else:
        source = repo_root / "src" / "relay.ts"
        use_product = source.exists()
    target = run_root / "relay.ts"
    if use_product:
        target.write_text(source.read_text(encoding="utf-8"), encoding="utf-8")
        log(f"协议预检使用扩展：{source}")
    else:
        target.write_text(PREFLIGHT_EXTENSION, encoding="utf-8")
        log("协议预检未找到 src/relay.ts，使用临时协议探针扩展（不验证产品扩展）")
    return target, use_product


def assert_only_isolated_fixture_auth(records: list[RequestRecord]) -> None:
    for record in records:
        check("x-api-key" not in record.headers, f"请求 #{record.index} 意外携带 x-api-key")
        authorization = record.headers.get("authorization")
        if authorization is not None:
            check(
                authorization == "Bearer loopback-only-fixture",
                f"请求 #{record.index} 携带了非隔离占位凭据：{authorization!r}",
            )


def assert_tool_inventory(records: list[RequestRecord]) -> list[str]:
    check(records, "没有捕获到任何模型请求")
    tools = records[0].body.get("tools")
    check(isinstance(tools, list), "模型请求缺少 tools 数组")
    names = sorted(
        str(tool.get("function", {}).get("name"))
        for tool in tools
        if isinstance(tool, dict) and isinstance(tool.get("function"), dict)
    )
    check(names == ["relay_present", "relay_suggest", "relay_wake"], f"暴露工具不符：{names}")
    return names


def assert_models_prompt(records: list[RequestRecord]) -> None:
    found = False
    for record in records:
        for message in request_messages(record):
            if message.get("role") in ("system", "developer") and MODELS_TITLE in message_text(message):
                found = True
                break
        if found:
            break
    check(found, "模型请求的系统提示未包含 models.md 内容")


def run_protocol_preflight(args: argparse.Namespace) -> int:
    run_id = uuid.uuid4().hex
    tokens = Tokens.create()
    repo_root = Path(__file__).resolve().parent.parent
    run_root = create_temp_root(run_id)
    server = LocalPiServer(tokens)
    rpc: PiRpcProcess | None = None
    rpc_resumed: PiRpcProcess | None = None
    succeeded = False
    recycle_note = ""
    try:
        agent_dir = run_root / "Pi 隔离 配置"
        relay_root = run_root / "Relay 根 目录"
        workspace = relay_root / "workspace"
        session_dir = relay_root / "sessions"
        child_temp = run_root / "子 临时"
        workspace.mkdir(parents=True, exist_ok=True)
        session_dir.mkdir(parents=True, exist_ok=True)
        write_models_config(agent_dir, server.base_url)
        base_env = sanitized_environment()
        env = build_test_environment(base_env, relay_root, agent_dir, child_temp)
        node, cli, version = locate_pi(env)
        extension_path, used_product_extension = copy_extension_for_preflight(repo_root, run_root, args.preflight_extension)
        models_text = (repo_root / "models.md").read_text(encoding="utf-8")
        args_list = build_pi_arguments(cli, session_dir, extension_path, models_text)
        log(f"协议预检：Pi {version}，模型 {MODEL_REF}，本地端 {server.base_url}")

        rpc = PiRpcProcess(node, args_list, workspace, env)
        state = rpc.command("get_state", timeout=20)["data"]
        check(isinstance(state.get("model"), dict), f"Pi 未选中模型：{state}")
        check(state["model"].get("id") == MODEL_ID, f"模型 ID 不符：{state['model']}")

        a_start = rpc.record_count()
        prompt_a = rpc.command("prompt", message=tokens.task_a, streamingBehavior="steer")
        check(prompt_a["data"].get("disposition") == "started", f"任务 A 未开始：{prompt_a}")
        rpc.wait_record(
            a_start,
            12,
            "任务 A 第一段流式文本",
            lambda record: record.get("type") == "message_update"
            and record.get("assistantMessageEvent", {}).get("type") == "text_delta"
            and record.get("assistantMessageEvent", {}).get("delta") == tokens.stream_a1,
        )
        record_a = server.requests[0]
        check(not record_a.finished, "看到第一段流式文本时，本地请求已结束")
        steer = rpc.command("steer", message=tokens.correction)
        check(steer["data"].get("disposition") in ("queued", "handled"), f"纠正未入队：{steer}")
        server.events["a_release"].set()
        rpc.wait_record(a_start, 25, "任务 A 纠正后结束", lambda record: record.get("type") == "agent_settled")
        correction_record = server.wait_request(
            0,
            5,
            "携带运行时纠正的第二次模型请求",
            lambda item: tokens.correction in item.last_user_text,
        )
        check(tokens.stream_a1 in correction_record.raw, "纠正后的上下文缺少任务 A 第一段内容")
        check(tokens.a_final in "".join(
            message_text(record.get("message", {}))
            for record in rpc.records_since(a_start)
            if record.get("type") == "message_update"
        ) or any(
            tokens.a_final in message_text(record.get("message", {}))
            for record in rpc.records_since(a_start)
            if record.get("type") == "message_end"
        ), "未看到纠正后的最终回复")
        log("通过：流式分片先于结束可见、运行时纠正被 Pi 接收")

        b_start_index = rpc.record_count()
        rpc.command("prompt", message=tokens.task_b, streamingBehavior="steer")
        server.wait_event("b_first_sent", 10, "任务 B 首段流")
        server.events["b_tool_gate"].set()
        rpc.wait_record(b_start_index, 25, "任务 B 工具循环结束", lambda record: record.get("type") == "agent_settled")
        b_records = rpc.records_since(b_start_index)
        suggest_events = [
            record
            for record in b_records
            if record.get("type") == "tool_execution_end" and record.get("toolName") == "relay_suggest"
        ]
        check(len(suggest_events) == 1, f"relay_suggest 实时结束事件数量异常：{len(suggest_events)}")
        suggest = suggest_events[0]
        check(suggest.get("isError") is False, f"relay_suggest 失败：{suggest}")
        suggest_details = suggest.get("result", {}).get("details")
        check(
            suggest_details == {"basis": tokens.basis, "impact": tokens.impact, "proposal": tokens.proposal},
            f"relay_suggest details 不符：{suggest_details}",
        )

        wake_start_index = rpc.record_count()
        rpc.command("prompt", message=tokens.schedule1, streamingBehavior="steer")
        rpc.wait_record(wake_start_index, 25, "relay_wake 工具循环结束", lambda record: record.get("type") == "agent_settled")
        wake_records = rpc.records_since(wake_start_index)
        wake_events = [
            record
            for record in wake_records
            if record.get("type") == "tool_execution_end" and record.get("toolName") == "relay_wake"
        ]
        check(len(wake_events) == 1, f"relay_wake 实时结束事件数量异常：{len(wake_events)}")
        wake_event = wake_events[0]
        check(wake_event.get("isError") is False, f"relay_wake 失败：{wake_event}")
        wake_details = wake_event.get("result", {}).get("details")
        check(
            wake_details == {"reason": tokens.wake_reason1, "delay_seconds": 4},
            f"relay_wake details 不符：{wake_details}",
        )

        assert_tool_inventory(server.requests)
        assert_models_prompt(server.requests)
        assert_only_isolated_fixture_auth(server.requests)
        log("说明：Pi 1.10.0 自定义 openai-completions 需要占位 apiKey，且会发送该隔离占位值；未使用环境凭据")
        log("通过：真实扩展工具 details、工具白名单、models.md 系统提示与本机无凭据请求")

        stop_start = rpc.record_count()
        server.events["stop_disconnected"].clear()
        rpc.command("prompt", message=tokens.stop_task, streamingBehavior="steer")
        rpc.wait_record(
            stop_start,
            10,
            "停止测试首段文本",
            lambda record: record.get("type") == "message_update"
            and record.get("assistantMessageEvent", {}).get("type") == "text_delta"
            and tokens.stop_chunk in record.get("assistantMessageEvent", {}).get("delta", ""),
        )
        rpc.command("abort")
        settled = rpc.wait_record(stop_start, 15, "停止后 agent_settled", lambda record: record.get("type") == "agent_settled")
        check(settled.get("aborted") is True, f"abort 后 agent_settled.aborted 不为真：{settled}")
        server.wait_event("stop_disconnected", 10, "停止后本地 SSE 连接断开")
        log("通过：abort 让 Pi 停止并断开本地流")

        session_id = state.get("sessionId")
        original_count = server.count()
        rpc.close()
        rpc = None
        rpc_resumed = PiRpcProcess(node, args_list, workspace, env)
        state2 = rpc_resumed.command("get_state", timeout=20)["data"]
        check(state2.get("sessionId") == session_id, f"重开未恢复原会话：{session_id} -> {state2.get('sessionId')}")
        time.sleep(0.6)
        check(server.count() == original_count, "Pi 重开时自动重放了历史请求")
        messages = rpc_resumed.command("get_messages")["data"].get("messages", [])
        message_blob = json.dumps(messages, ensure_ascii=False)
        for token in (tokens.task_a, tokens.correction, tokens.task_b, tokens.stop_task):
            check(token in message_blob, f"恢复会话缺少记录：{token}")
        check(
            tokens.proposal in message_blob and "relay_suggest" in message_blob,
            "恢复会话缺少历史 relay_suggest toolResult",
        )

        resume_start = rpc_resumed.record_count()
        rpc_resumed.command("prompt", message=tokens.resume_task, streamingBehavior="steer")
        rpc_resumed.wait_record(
            resume_start,
            20,
            "恢复会话后的新请求结束",
            lambda record: record.get("type") == "agent_settled",
        )
        resume_record = server.wait_request(
            original_count,
            5,
            "恢复会话后的新模型请求",
            lambda item: tokens.resume_task in item.last_user_text,
        )
        user_texts = user_message_texts(resume_record)
        for token in (tokens.task_a, tokens.correction, tokens.task_b, tokens.resume_task):
            count = sum(text.count(token) for text in user_texts)
            check(count == 1, f"恢复后请求中 {token} 出现 {count} 次，应为 1 次")
        assert_only_isolated_fixture_auth(server.requests)
        session_files = list(session_dir.rglob("*.jsonl"))
        check(session_files, f"会话目录没有 JSONL：{session_dir}")
        header = json.loads(session_files[0].read_text(encoding="utf-8").splitlines()[0])
        check(Path(header.get("cwd", "")).resolve() == workspace.resolve(), f"Pi 工作目录不符：{header.get('cwd')}")
        log("通过：关闭重开恢复原会话，新请求带纠正且不重放旧输入")

        log(
            f"协议预检完成：requests={server.count()}，tools=relay_present,relay_suggest,relay_wake，"
            f"product_extension={used_product_extension}"
        )
        rpc_resumed.close()
        rpc_resumed = None
        succeeded = True
        if args.keep_temp:
            log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if rpc_resumed is not None:
            rpc_resumed.close()
        if rpc is not None:
            rpc.close()
        server.close()
        if not succeeded:
            if rpc is not None:
                recent = rpc.records_since(max(0, rpc.record_count() - 12))
                log("Pi 最近事件：" + json.dumps(recent, ensure_ascii=False)[:4000])
                log("Pi stderr：" + rpc.stderr_text()[-4000:])
            if rpc_resumed is not None:
                recent = rpc_resumed.records_since(max(0, rpc_resumed.record_count() - 12))
                log("重开 Pi 最近事件：" + json.dumps(recent, ensure_ascii=False)[:4000])
                log("重开 Pi stderr：" + rpc_resumed.stderr_text()[-4000:])
            log("HTTP 请求摘要：" + json.dumps(server.snapshot(), ensure_ascii=False))
            if server.errors:
                log("模拟端错误：" + "\n".join(server.errors)[-4000:])
            log(f"协议预检失败，临时证据保留在：{run_root}")
        elif not args.keep_temp:
            recycle_note = recycle_owned_temp(run_root, run_id)
            if recycle_note:
                log(recycle_note)


def option_value(args: list[str], name: str) -> str | None:
    for index, item in enumerate(args):
        if item == name and index + 1 < len(args):
            return args[index + 1]
        prefix = name + "="
        if item.startswith(prefix):
            return item[len(prefix) :]
    return None


def option_present(args: list[str], name: str) -> bool:
    return any(item == name or item.startswith(name + "=") for item in args)


def normalized_newlines(text: str) -> str:
    return text.replace("\r\n", "\n").replace("\r", "\n")


def assert_pi_launch(
    argv: list[str],
    relay_root: Path,
    repository: Path,
    models_text: str,
) -> None:
    check(len(argv) >= 3, f"Pi 命令行异常短：{argv}")
    check(option_value(argv, "--mode") == "rpc", f"Pi 未以 RPC 模式启动：{argv[:6]}")
    check(option_value(argv, "--session-id") == SESSION_ID, "Pi --session-id 不是 relay-manager")
    session_dir = option_value(argv, "--session-dir")
    check(session_dir is not None, "Pi 缺少 --session-dir")
    check(
        Path(session_dir).resolve() == (relay_root / "sessions").resolve(),
        f"Pi 会话目录未隔离：{session_dir}",
    )
    for flag in (
        "--no-extensions",
        "--no-mcp",
        "--no-skills",
        "--no-context-files",
        "--no-approve",
        "--no-prompt-templates",
        "--offline",
    ):
        check(option_present(argv, flag), f"Pi 启动缺少 {flag}")
    extension_values = []
    for index, item in enumerate(argv):
        if item in ("-e", "--extension") and index + 1 < len(argv):
            extension_values.append(argv[index + 1])
        elif item.startswith("--extension="):
            extension_values.append(item.split("=", 1)[1])
    check(extension_values, "Pi 启动未显式加载扩展")
    extension = Path(extension_values[-1])
    check(extension.is_file(), f"Pi 扩展文件不存在：{extension}")
    check(
        extension.resolve().parent == relay_root.resolve(),
        f"Pi 扩展未部署在隔离 root：{extension}",
    )
    check(
        re.fullmatch(r"relay(?:-[0-9a-fA-F]{16})?\.ts", extension.name) is not None,
        f"Pi 扩展文件名异常：{extension.name}",
    )
    if extension.name != "relay.ts":
        log(f"提示：当前 -e 使用 {extension.name}，而非字面 root\\relay.ts")
    source_extension = repository / "src" / "relay.ts"
    if source_extension.exists():
        deployed_text = normalized_newlines(extension.read_text(encoding="utf-8")).strip()
        source_text = normalized_newlines(source_extension.read_text(encoding="utf-8")).strip()
        check(deployed_text == source_text, "root 内嵌扩展与 src/relay.ts 不一致")
    tools_value = option_value(argv, "--tools")
    check(tools_value is not None, "Pi 启动缺少 --tools")
    tools = sorted(item.strip() for item in tools_value.split(",") if item.strip())
    check(tools == ["relay_present", "relay_suggest", "relay_wake"], f"Pi 工具白名单不符：{tools}")
    prompt = option_value(argv, "--append-system-prompt")
    check(prompt is not None, "Pi 启动缺少 --append-system-prompt")
    check(
        normalized_newlines(prompt).strip() == normalized_newlines(models_text).strip(),
        "Pi --append-system-prompt 不是内嵌的 models.md 内容",
    )
    check(option_value(argv, "--model") == MODEL_REF, f"Pi --model 不符：{option_value(argv, '--model')}")
    check(option_value(argv, "--api-key") is None, "Pi 命令行不应携带 --api-key")


def assert_session_cwd(relay_root: Path, workspace: Path) -> dict[str, Any]:
    sessions_dir = relay_root / "sessions"

    def find_header() -> dict[str, Any] | None:
        if not sessions_dir.exists():
            return None
        for path in sorted(sessions_dir.rglob("*.jsonl")):
            try:
                lines = path.read_text(encoding="utf-8").splitlines()
                if lines:
                    header = json.loads(lines[0])
                    if isinstance(header, dict) and header.get("cwd"):
                        return header
            except Exception:
                continue
        return None

    header = wait_until(find_header, 12, f"Pi 会话文件位于 {sessions_dir}")
    cwd_value = Path(str(header.get("cwd", ""))).resolve()
    check(cwd_value == workspace.resolve(), f"Pi 工作目录不符：{cwd_value} != {workspace.resolve()}")
    log(f"通过：Pi 会话工作目录为 {workspace}")
    return header


def launch_relay(exe_copy: Path, cwd: Path, env: dict[str, str]) -> subprocess.Popen[Any]:
    startup = subprocess.STARTUPINFO()
    startup.dwFlags |= getattr(subprocess, "STARTF_USESHOWWINDOW", 0x00000001)
    startup.wShowWindow = 0
    creation_flags = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0)
    return subprocess.Popen(
        [str(exe_copy)],
        cwd=str(cwd),
        env=env,
        startupinfo=startup,
        creationflags=creation_flags,
    )


def attach_relay_window(pid: int, timeout: float) -> RelayWindow:
    def locate() -> HWND | None:
        for hwnd in top_windows_for_pid(pid):
            if top_window_title(hwnd) != "Relay":
                continue
            if find_control(hwnd, 101) and find_control(hwnd, 107) and find_control(hwnd, 110):
                return hwnd
        return None

    hwnd = wait_until(locate, timeout, f"定位 Relay 主窗口 PID={pid}")
    window = RelayWindow(hwnd)
    wait_until(
        lambda: all(find_control(hwnd, control_id) is not None for control_id in range(101, 111)),
        8,
        "Relay 创建控件 101..110",
    )
    window.controls.clear()
    return window


def wait_ready(ui: RelayWindow, timeout: float, description: str = "Relay 就绪") -> None:
    wait_until(
        lambda: "状态：就绪" in ui.text(110) and ui.enabled(102) and ui.text(102) == "发送",
        timeout,
        description,
        0.06,
    )


def submit_text(ui: RelayWindow, text: str) -> None:
    ui.set_text(101, text)
    wait_until(lambda: ui.text(101) == text, 3, "输入框接受文本")
    ui.click(102)


def wait_wake_pending(ui: RelayWindow, reason: str, timeout: float) -> str:
    def pending() -> str | None:
        text = ui.text(109)
        if reason in text and "待确认" in text and "剩余约" in text and re.search(r"\d", text):
            return text
        return None

    text = wait_until(pending, timeout, f"显示预约理由与倒计时：{reason}", 0.06)
    check(ui.enabled(105), "预约待确认时“允许一次”未启用")
    check(ui.enabled(106), "预约待确认时“取消唤醒”未启用")
    return text


def close_relay_gracefully(
    proc: subprocess.Popen[Any],
    ui: RelayWindow,
    tracker: ProcessTracker,
    timeout: float,
) -> None:
    descendants = tracker.refresh(proc.pid)
    try:
        ui.close()
    except SmokeError:
        if proc.poll() is None:
            raise
    try:
        proc.wait(timeout=timeout)
    except subprocess.TimeoutExpired as exc:
        raise SmokeError(f"关闭 Relay 窗口后进程未退出：{proc.pid}") from exc

    def children_gone() -> bool:
        return not any(tracker.alive(info) for info in descendants)

    wait_until(children_gone, 6, "关窗后自启的 Pi 子进程退出")


def run_ui_test(args: argparse.Namespace) -> int:
    exe_source = Path(args.exe).expanduser().resolve()
    check(exe_source.is_file(), f"找不到待测试 exe：{exe_source}")
    repository = Path(__file__).resolve().parent.parent
    models_text = (repository / "models.md").read_text(encoding="utf-8")
    run_id = uuid.uuid4().hex
    tokens = Tokens.create()
    run_root = create_temp_root(run_id)
    server = LocalPiServer(tokens)
    tracker = ProcessTracker()
    apps: list[tuple[subprocess.Popen[Any], RelayWindow | None]] = []
    last_ui: RelayWindow | None = None
    succeeded = False
    recycle_note = ""
    deadline = time.monotonic() + args.timeout
    reconnect_tested = False
    try:
        copy_dir = run_root / "复制 到 中文 空格 目录"
        copy_dir.mkdir(parents=True, exist_ok=True)
        exe_copy = copy_dir / f"Relay 验收 {tokens.nonce}.exe"
        shutil.copy2(exe_source, exe_copy)
        unrelated_cwd = run_root / "无关 启始 目录"
        unrelated_cwd.mkdir(parents=True, exist_ok=True)
        relay_root = run_root / "Relay 数据 根目录"
        agent_dir = run_root / "Pi 隔离 配置"
        child_temp = run_root / "子 临时"
        workspace = relay_root / "workspace"
        workspace.mkdir(parents=True, exist_ok=True)
        write_models_config(agent_dir, server.base_url)
        base_env = sanitized_environment()
        env = build_test_environment(base_env, relay_root, agent_dir, child_temp)
        node, cli, version = locate_pi(env)
        check(node.exists() and cli.exists(), "Pi 或 Node 不可用")

        def budget(seconds: float) -> float:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise SmokeError("端到端测试总超时")
            return min(seconds, remaining)

        def sleep_until_limit(target: float) -> None:
            remaining = target - time.monotonic()
            if remaining > 0:
                if time.monotonic() + remaining > deadline + 1:
                    raise SmokeError("端到端测试总超时（等待倒计时）")
                time.sleep(remaining)

        log(f"UT 测试：exe={exe_copy}，Pi {version}，本地端 {server.base_url}")
        proc = launch_relay(exe_copy, unrelated_cwd, env)
        apps.append((proc, None))
        ui = attach_relay_window(proc.pid, budget(20))
        apps[-1] = (proc, ui)
        last_ui = ui
        wait_ready(ui, budget(25), "首次启动就绪")
        wait_until(lambda: not server.requests, 2, "启动阶段不发起模型请求")

        pi_entries = wait_until(
            lambda: tracker.pi_children(proc.pid),
            budget(10),
            "定位 Relay 启动的 Pi node 子进程",
        )
        pi_info, _pi_cmdline, pi_argv = pi_entries[0]
        assert_pi_launch(pi_argv, relay_root, repository, models_text)
        log("通过：隔离路径启动、真实 Pi 参数、模型/工具白名单与内嵌 models.md")

        submit_text(ui, tokens.task_a)
        server.wait_event("a_first_sent", budget(12), "任务 A 第一段流式文本")
        assert_session_cwd(relay_root, workspace)
        log("通过：首次模型请求已生成会话，Pi 会话工作目录正确")
        ui.wait_for_text((107,), tokens.stream_a1, budget(12), "界面在完成前显示 A 流式首片")
        check(not server.requests[0].finished, "界面显示首片时任务 A 流已结束")
        wait_until(
            lambda: ui.text(102) == "纠正" and ui.enabled(103),
            6,
            "任务 A 运行中“纠正/停止”状态",
        )
        submit_text(ui, tokens.correction)
        wait_until(lambda: ui.text(101) == "", 4, "运行时纠正提交后清空输入")
        ui.wait_for_text((107,), tokens.correction, 4, "运行时纠正显示在历史")
        time.sleep(0.2)
        server.events["a_release"].set()
        ui.wait_for_text((107,), tokens.a_final, budget(20), "纠正后的最终回复")
        wait_ready(ui, budget(12), "任务 A 纠正后恢复就绪")
        correction_request = server.wait_request(
            1,
            budget(8),
            "携带运行时纠正的模型请求",
            lambda item: tokens.correction in item.last_user_text,
        )
        check(tokens.stream_a1 in correction_request.raw, "纠正请求缺少已流出的 A 首片")
        check(tokens.stream_a2 in correction_request.raw, "纠正请求缺少 A 完整首轮回复")
        check(
            tokens.task_a in ui.text(107)
            and tokens.correction in ui.text(107)
            and tokens.a_final in ui.text(107),
            "任务 A 历史记录不完整",
        )
        log("通过：流式先于结束可见、运行时纠正进入下一模型请求")

        submit_text(ui, tokens.task_b)
        server.wait_event("b_first_sent", budget(12), "任务 B 首段流式文本")
        ui.wait_for_text((107,), tokens.b_start, budget(12), "任务 B 流式文本显示")
        ui.set_text(101, tokens.draft)
        wait_until(lambda: ui.text(101) == tokens.draft, 4, "写入未发送草稿")
        server.events["b_tool_gate"].set()
        ui.wait_for_text((108,), tokens.proposal, budget(15), "真实扩展生成建议")
        notices = ui.text(108)
        for marker in (tokens.basis, tokens.impact, tokens.proposal, "实时建议"):
            check(marker in notices, f"建议区缺少 {marker}")
        check(ui.text(101) == tokens.draft, "实时建议覆盖了未发送草稿")
        ui.wait_for_text((107,), tokens.b_final, budget(15), "任务 B 最终回复")
        wait_ready(ui, budget(12), "任务 B 完成后恢复就绪")
        check(ui.text(101) == tokens.draft, "任务 B 完成后草稿被改写")
        check("未预约唤醒" in ui.text(109), "建议不应产生唤醒预约")
        ui.set_text(101, "")
        log("通过：两项任务、实时建议来自扩展且不覆盖草稿")

        before_stop = server.count()
        server.events["stop_disconnected"].clear()
        submit_text(ui, tokens.stop_task)
        ui.wait_for_text((107,), tokens.stop_chunk, budget(12), "停止前流式片段显示")
        check(not server.requests[before_stop].finished, "停止前本地流已结束")
        check(ui.enabled(103), "流式运行中停止按钮未启用")
        ui.click(103, timeout_ms=8000)
        server.wait_event("stop_disconnected", budget(12), "停止后 Pi 断开本地 SSE")
        stop_record = server.requests[before_stop]
        wait_until(lambda: stop_record.finished and stop_record.aborted, budget(8), "停止请求被标记为中止")
        wait_until(
            lambda: not ui.enabled(103) and "已停止" in ui.text(110),
            budget(12),
            "停止后界面回到非运行状态",
        )
        check(tokens.stop_chunk in ui.text(107), "停止后历史未保留已流出的片段")
        time.sleep(0.6)
        check(server.count() == before_stop + 1, "停止后发生了自动重放或额外请求")
        log("通过：停止按钮中止 Pi 与本地流，且不自动重放")

        if not args.skip_reconnect:
            wait_until(
                lambda: ui.enabled(102)
                and ui.text(102) == "发送"
                and not ui.enabled(103),
                budget(10),
                "断线测试前可发送且非运行中",
            )
            current_pi = tracker.pi_children(proc.pid)
            check(current_pi, "未定位到进行中断线测试所需的 Pi node 子进程")
            streaming_info, _streaming_line, _streaming_argv = current_pi[0]
            count_before_streaming_drop = server.count()
            server.events["drop_streaming"].clear()
            submit_text(ui, tokens.drop_task)
            drop_record = server.wait_request(
                count_before_streaming_drop,
                budget(12),
                "进行中断线任务的本地 SSE 请求",
                lambda item: tokens.drop_task in item.last_user_text,
            )
            server.wait_event("drop_streaming", budget(12), "进行中断线任务的首个唯一片段")
            ui.wait_for_text((107,), tokens.drop_chunk, budget(12), "断线前显示首个唯一片段")
            check(not drop_record.finished, "首个唯一片段显示时本地 SSE 已结束")
            check(ui.enabled(103), "进行中断线测试时停止按钮未启用")
            check(
                tracker.terminate(streaming_info),
                "无法终止进行中断线测试的 Pi 子进程",
            )
            wait_until(
                lambda: not tracker.alive(streaming_info),
                budget(6),
                "进行中断线后旧 Pi 退出",
            )
            server.wait_http_closed(drop_record, budget(12), "进行中断线后本地 SSE 关闭")
            check(drop_record.aborted, "进行中断线后本地 SSE 未标记中止")
            local_incomplete = "本地片段，连接中断，回复未完成"
            wait_until(
                lambda: ui.enabled(104)
                and ("连接中断" in ui.text(110) or "断开" in ui.text(110)),
                budget(10),
                "进行中断线后重连按钮启用",
            )
            drop_history = ui.text(107)
            check(tokens.drop_chunk in drop_history, "断线后未保留原先可见的唯一片段")
            check(
                f"管理模型（{local_incomplete}）" in drop_history,
                "断线后可见片段未标为本地未完成",
            )
            check(
                drop_history.count(local_incomplete) == 1,
                "本地未完成标记未恰好出现一次",
            )
            check(not ui.enabled(102), "断线后发送按钮未禁用")
            count_before_streaming_reconnect = server.count()
            time.sleep(0.8)
            check(
                server.count() == count_before_streaming_reconnect,
                "断线后等待重连期间自动重发了进行中请求",
            )
            ui.click(104, timeout_ms=12000)
            streaming_new_pi = wait_until(
                lambda: next(
                    (
                        entry
                        for entry in tracker.pi_children(proc.pid)
                        if entry[0].pid != streaming_info.pid
                    ),
                    None,
                ),
                budget(20),
                "进行中断线后重连启动新的 Pi 子进程",
            )
            wait_ready(ui, budget(22), "进行中断线重连恢复就绪")
            time.sleep(0.8)
            check(
                server.count() == count_before_streaming_reconnect,
                "进行中断线重连时自动重放了旧模型请求",
            )
            assert_pi_launch(streaming_new_pi[2], relay_root, repository, models_text)
            reconnect_history = ui.text(107)
            check(tokens.drop_chunk in reconnect_history, "重连后原先可见的唯一片段丢失")
            check(
                f"管理模型（{local_incomplete}）" in reconnect_history,
                "重连后可见片段未保留本地未完成标记",
            )
            check(
                reconnect_history.count(local_incomplete) == 1,
                "重连后本地未完成标记未恰好出现一次",
            )
            check(ui.enabled(102), "重连恢复就绪后发送按钮仍禁用")

            count_before_reconnect = server.count()
            submit_text(ui, tokens.reconnect_task)
            ui.wait_for_text((107,), tokens.reconnect_reply, budget(15), "重连后发送新消息")
            wait_ready(ui, budget(12), "重连后新消息完成")
            reconnect_record = server.wait_request(
                count_before_reconnect,
                budget(8),
                "重连后模型请求",
                lambda item: tokens.reconnect_task in item.last_user_text,
            )
            reconnect_users = user_message_texts(reconnect_record)
            for marker in (
                tokens.task_a,
                tokens.correction,
                tokens.task_b,
                tokens.drop_task,
                tokens.reconnect_task,
            ):
                check(
                    sum(text.count(marker) for text in reconnect_users) == 1,
                    f"重连请求中 {marker} 出现次数异常",
                )
            check(
                not any(tokens.drop_chunk in text for text in reconnect_users),
                "本地未完成片段被作为已完成助手消息送入新请求",
            )
            check(
                server.count() == count_before_reconnect + 1,
                "进行中断线重连后的单条输入产生了额外请求",
            )
            reconnect_tested = True
            log("通过：进行中流式片段断线后保留为本地未完成，不自动重放且可再次发送")

        wait_ready(ui, budget(10), "取消预约测试前就绪")
        schedule1_started = time.monotonic()
        submit_text(ui, tokens.schedule1)
        wait_wake_pending(ui, tokens.wake_reason1, budget(15))
        wait_ready(ui, budget(12), "第一个预约登记完成")
        check("待确认" in ui.text(109), "新预约未显示待确认")
        submit_text(ui, tokens.schedule2)
        ui.wait_for_text((107,), "未覆盖现有预约", budget(15), "第二个预约被拒绝覆盖")
        wait_ready(ui, budget(12), "第二个预约处理完成")
        wake_text = ui.text(109)
        check(tokens.wake_reason1 in wake_text, "现有预约被新预约覆盖")
        check(tokens.wake_reason2 not in wake_text, "界面显示了被拒绝覆盖的第二个理由")
        check("同一时间只保留一个" in ui.text(107), "界面未解释单预约限制")
        count_after_schedule2 = server.count()
        ui.click(106)
        wait_until(lambda: "未预约唤醒" in ui.text(109) and not ui.enabled(106), budget(6), "取消后清除预约")
        check("预约已取消" in ui.text(107), "取消操作没有可读记录")
        sleep_until_limit(schedule1_started + 5.3)
        check(server.count() == count_after_schedule2, "取消后的预约仍触发了模型请求")
        log("通过：预约不自动覆盖、取消后到期不触发")

        wait_ready(ui, budget(10), "允许一次测试前就绪")
        submit_text(ui, tokens.schedule_once)
        wait_wake_pending(ui, tokens.wake_once, budget(15))
        wait_ready(ui, budget(12), "允许一次预约登记完成")
        count_after_once_ack = server.count()
        server.arm_wake(tokens.wake_once)
        ui.click(105)
        ui.wait_for_text((109,), "已允许一次", budget(4), "点击允许一次后的状态")
        server.wait_count(count_after_once_ack + 1, budget(10), "预约到期触发模型请求")
        wake_record = server.requests[count_after_once_ack]
        check(tokens.wake_once in wake_record.raw, "到期提醒未携带预约理由")
        wake_prompt = wake_record.last_user_text or message_text(request_messages(wake_record)[-1])
        check(
            ("系统提醒" in wake_prompt or "系统通知" in wake_prompt)
            and ("非用户授权" in wake_prompt or "非用户指令" in wake_prompt),
            "到期提醒未明确标注系统提醒与非用户授权",
        )
        check("复核" in wake_prompt, "到期提醒未要求复核")
        check("最新" in wake_prompt and "纠正" in wake_prompt, "到期提醒未要求结合最新纠正")
        check(
            any(marker in wake_prompt for marker in ("只能给出意见", "仅给出意见", "只给意见")),
            "到期提醒未限制只能给出意见",
        )
        check(
            "JSON 数据" in wake_prompt and json.dumps(tokens.wake_once, ensure_ascii=False) in wake_prompt,
            "到期提醒未把理由编码为 JSON 数据",
        )
        check(
            "系统提醒 · 非用户授权" in ui.text(107),
            "界面未将到期提醒明确标为系统提醒/非用户授权",
        )
        ui.wait_for_text((107,), tokens.wake_reply, budget(15), "预约唤醒后的回复")
        wait_ready(ui, budget(12), "预约唤醒轮次完成")
        wait_until(lambda: "未预约唤醒" in ui.text(109), budget(6), "发送前消费预约")
        time.sleep(2.4)
        check(server.count() == count_after_once_ack + 1, "一次预约触发后发生重复或自动续约")
        log("通过：允许一次后到期发送单条系统提醒并消费预约，不自动续约")

        wait_ready(ui, budget(10), "撤回授权测试前就绪")
        withdraw_started = time.monotonic()
        submit_text(ui, tokens.schedule_withdraw)
        wait_wake_pending(ui, tokens.wake_reason3, budget(15))
        wait_ready(ui, budget(12), "撤回授权预约登记完成")
        ui.click(105)
        ui.wait_for_text((109,), "已允许一次", budget(4), "撤回前预约先进入已允许")
        submit_text(ui, tokens.withdraw_user)
        wait_until(
            lambda: tokens.wake_reason3 in ui.text(109)
            and "待确认" in ui.text(109)
            and ("退回待确认" in ui.text(109) or "重新确认" in ui.text(109)),
            budget(6),
            "新用户纠正撤回允许并解释退回待确认",
        )
        check(ui.enabled(105), "撤回后“允许一次”未重新启用")
        check(ui.text(101) == "", "撤回测试输入框提交后未清空")
        ui.wait_for_text((107,), tokens.withdraw_ack, budget(15), "撤回授权用户消息的回复")
        wait_ready(ui, budget(12), "撤回授权轮次完成")
        count_after_withdraw_ack = server.count()
        sleep_until_limit(withdraw_started + 6.3)
        check(server.count() == count_after_withdraw_ack, "已撤回授权的旧预约仍自动触发")
        ui.click(106)
        wait_until(lambda: "未预约唤醒" in ui.text(109), budget(5), "清理撤回后的待确认预约")
        log("通过：新用户纠正令已允许预约退回待确认并解释，到期不自动发送")

        wait_ready(ui, budget(10), "关窗到期测试前就绪")
        closed_started = time.monotonic()
        submit_text(ui, tokens.schedule_closed)
        wait_wake_pending(ui, tokens.wake_reason4, budget(15))
        wait_ready(ui, budget(12), "关窗测试预约登记完成")
        count_before_closed_allow = server.count()
        ui.click(105)
        ui.wait_for_text((109,), "已允许一次", budget(4), "关窗前预约允许一次")
        check(time.monotonic() - closed_started < 5.0, "关窗测试操作过慢，可能已到预约时间")
        close_relay_gracefully(proc, ui, tracker, timeout=10)
        last_ui = None
        sleep_until_limit(closed_started + 7.3)
        check(server.count() == count_before_closed_allow, "关窗期间已到期预约被补发")

        proc2 = launch_relay(exe_copy, unrelated_cwd, env)
        apps.append((proc2, None))
        ui2 = attach_relay_window(proc2.pid, budget(20))
        apps[-1] = (proc2, ui2)
        last_ui = ui2
        wait_ready(ui2, budget(25), "关窗重开就绪")
        time.sleep(1.0)
        check(server.count() == count_before_closed_allow, "关窗重开自动补发预约或重放历史")
        check("未预约唤醒" in ui2.text(109), "重开后仍残留已到期预约")
        history = ui2.text(107)
        for marker in (tokens.task_a, tokens.correction, tokens.task_b, tokens.withdraw_user):
            check(marker in history, f"重开后历史缺少 {marker}")
        check(tokens.a_final in history and tokens.b_final in history, "重开后缺少关键回复")
        historical_notices = ui2.text(108)
        for marker in (tokens.basis, tokens.impact, tokens.proposal, "历史建议（仅展示，不执行）"):
            check(marker in historical_notices, f"重开后历史建议区缺少 {marker}")
        draft_after_reopen = tokens.draft + "_重开"
        ui2.set_text(101, draft_after_reopen)
        time.sleep(1.2)
        check(ui2.text(101) == draft_after_reopen, "重开后历史建议覆盖或执行了草稿")
        check(server.count() == count_before_closed_allow, "重开展示历史建议时触发了额外请求")

        count_before_resume = server.count()
        submit_text(ui2, tokens.resume_task)
        resume_record = server.wait_request(
            count_before_resume,
            budget(15),
            "恢复会话后的第一个模型请求",
            lambda item: tokens.resume_task in item.last_user_text,
        )
        ui2.wait_for_text((107,), tokens.resume_reply, budget(15), "恢复会话后的新回复")
        wait_ready(ui2, budget(12), "恢复后的新请求完成")
        time.sleep(0.8)
        check(server.count() == count_before_resume + 1, "恢复后新输入产生额外模型请求")
        resume_users = user_message_texts(resume_record)
        required_once = [
            tokens.task_a,
            tokens.correction,
            tokens.task_b,
            tokens.withdraw_user,
            tokens.resume_task,
        ]
        if reconnect_tested:
            required_once.append(tokens.reconnect_task)
            required_once.append(tokens.drop_task)
        for marker in required_once:
            count = sum(text.count(marker) for text in resume_users)
            check(count == 1, f"恢复后上下文里 {marker} 出现 {count} 次，应为 1 次")
        if reconnect_tested:
            check(
                not any(tokens.drop_chunk in text for text in resume_users),
                "恢复后的上下文把断线前本地未完成片段当作已完成回复重放",
            )
        for marker in (tokens.stop_task, tokens.schedule1, tokens.schedule2, tokens.schedule_once, tokens.schedule_withdraw, tokens.schedule_closed):
            count = sum(text.count(marker) for text in resume_users)
            check(count <= 1, f"恢复后上下文中 {marker} 被重复发送 {count} 次")
        check(
            not any(tokens.wake_reason4 in text for text in resume_users),
            "关窗到期预约在重开后成为新的用户消息",
        )
        assert_session_cwd(relay_root, workspace)
        assert_tool_inventory(server.requests)
        assert_models_prompt(server.requests)
        assert_only_isolated_fixture_auth(server.requests)
        check(not server.errors, "本地模拟端出现处理错误：" + "\n".join(server.errors)[-1000:])
        log("通过：关窗到期不补发，重开恢复原会话含纠正，新请求不重放旧输入")

        close_relay_gracefully(proc2, ui2, tracker, timeout=10)
        last_ui = None

        # 补充启动失败验收：空 Pi 配置且取消 RELAY_MODEL，仅使用临时目录和本机离线环境。
        no_model_relay = run_root / "Relay 无模型 数据"
        no_model_agent = run_root / "Pi 无模型 空配置"
        no_model_agent.mkdir(parents=True, exist_ok=True)
        check(not any(no_model_agent.iterdir()), "无模型临时 PI_CODING_AGENT_DIR 启动前非空")
        no_model_env = build_test_environment(
            base_env,
            no_model_relay,
            no_model_agent,
            run_root / "子 临时 无模型",
        )
        no_model_env.pop("RELAY_MODEL", None)
        no_model_env.pop("RELAY_PI", None)
        no_model_env["PI_OFFLINE"] = "1"
        for name in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"):
            no_model_env[name] = "http://127.0.0.1:1"
        no_model_env["NO_PROXY"] = "127.0.0.1,localhost"
        credential_markers = (
            "API_KEY",
            "APIKEY",
            "AUTH_TOKEN",
            "ACCESS_TOKEN",
            "SECRET",
            "PASSWORD",
            "CREDENTIAL",
        )
        check(
            not any(
                any(marker in key.upper() for marker in credential_markers)
                for key in no_model_env
            ),
            "无模型测试环境仍含凭据变量",
        )
        check("RELAY_MODEL" not in no_model_env, "无模型测试环境未取消 RELAY_MODEL")
        count_before_no_model = server.count()
        proc_no_model = launch_relay(exe_copy, unrelated_cwd, no_model_env)
        apps.append((proc_no_model, None))
        ui_no_model = attach_relay_window(proc_no_model.pid, budget(20))
        apps[-1] = (proc_no_model, ui_no_model)
        last_ui = ui_no_model
        def no_model_settled() -> str | None:
            status = ui_no_model.text(110)
            if (
                "模型：未配置" in status
                and "请在 Pi 中配置模型与认证后重连" in status
                and "修改了环境变量，请重开 Relay" in status
                and not ui_no_model.enabled(102)
                and ui_no_model.enabled(104)
            ):
                return status
            return None

        no_model_status = wait_until(no_model_settled, budget(15), "无模型启动配置提示与按钮状态")
        log(f"无模型启动显示：{no_model_status}")
        for marker in ("模型：未配置", "请在 Pi 中配置模型与认证后重连", "修改了环境变量，请重开 Relay"):
            check(marker in no_model_status, f"无模型启动提示缺少 {marker}：{no_model_status}")
        check(
            ui_no_model.text(104) == "重连" and ui_no_model.enabled(104),
            "无模型启动失败后重连按钮不可用",
        )
        check(not ui_no_model.enabled(102), "无模型启动失败后发送按钮未禁用")
        check(server.count() == count_before_no_model, "无模型场景产生本地模型请求")

        tracked_before_no_model_retry = set(tracker.tracked)
        ui_no_model.click(104)

        def no_model_retry_started() -> str | None:
            status = ui_no_model.text(110)
            fresh = [
                item
                for item in tracker.refresh(proc_no_model.pid)
                if item.pid not in tracked_before_no_model_retry
                and item.exe.lower() == "node.exe"
            ]
            if fresh or "正在恢复会话" in status or "模型：加载中" in status:
                return status + (f"［新 Pi PID={fresh[0].pid}］" if fresh else "")
            return None

        no_model_retry_evidence = wait_until(
            no_model_retry_started, budget(5), "无模型点击重连后实际重新启动 Pi"
        )
        log(f"无模型点击重连即时显示：{no_model_retry_evidence}")
        no_model_retry_status = wait_until(
            no_model_settled,
            budget(15),
            "无模型重连后配置提示与按钮状态",
        )
        log(f"无模型重连后显示：{no_model_retry_status}")
        for marker in ("模型：未配置", "请在 Pi 中配置模型与认证后重连", "修改了环境变量，请重开 Relay"):
            check(
                marker in no_model_retry_status,
                f"无模型重连提示缺少 {marker}：{no_model_retry_status}",
            )
        check(
            ui_no_model.text(104) == "重连" and ui_no_model.enabled(104),
            "无模型重连失败后重连按钮不可用",
        )
        check(not ui_no_model.enabled(102), "无模型重连失败后发送按钮未禁用")
        check(server.count() == count_before_no_model, "无模型重连产生了本地模型请求")
        close_relay_gracefully(proc_no_model, ui_no_model, tracker, timeout=10)
        last_ui = None

        # 补充启动失败验收：RELAY_PI 指向不存在的绝对 exe。
        missing_pi_relay = run_root / "Relay 缺失 Pi 数据"
        missing_pi_agent = run_root / "Pi 缺失 配置"
        missing_pi_agent.mkdir(parents=True, exist_ok=True)
        missing_pi_entry = run_root / "缺失 Pi 入口" / "不存在 的 Pi.exe"
        missing_pi_entry.parent.mkdir(parents=True, exist_ok=True)
        check(
            missing_pi_entry.is_absolute() and not missing_pi_entry.exists(),
            "缺失 Pi 路径必须是不存在的绝对路径",
        )
        missing_pi_env = build_test_environment(
            base_env,
            missing_pi_relay,
            missing_pi_agent,
            run_root / "子 临时 缺失 Pi",
        )
        missing_pi_env["RELAY_PI"] = str(missing_pi_entry)
        missing_pi_env["PI_OFFLINE"] = "1"
        count_before_missing_pi = server.count()
        proc_missing_pi = launch_relay(exe_copy, unrelated_cwd, missing_pi_env)
        apps.append((proc_missing_pi, None))
        ui_missing_pi = attach_relay_window(proc_missing_pi.pid, budget(20))
        apps[-1] = (proc_missing_pi, ui_missing_pi)
        last_ui = ui_missing_pi
        ui_missing_pi.wait_for_text((110,), "无法启动 Pi", budget(10), "缺失 Pi 启动提示")
        missing_pi_status = ui_missing_pi.text(110)
        log(f"缺失 Pi 启动显示：{missing_pi_status}")
        for marker in ("模型：未连接", "无法启动 Pi", "RELAY_PI", str(missing_pi_entry)):
            check(
                marker in missing_pi_status,
                f"缺失 Pi 启动提示缺少 {marker}：{missing_pi_status}",
            )
        check(
            ui_missing_pi.text(104) == "重连" and ui_missing_pi.enabled(104),
            "缺失 Pi 启动失败后重连按钮不可用",
        )
        ui_missing_pi.click(104)
        time.sleep(0.3)
        missing_pi_retry_status = ui_missing_pi.text(110)
        log(f"缺失 Pi 点击重连后显示：{missing_pi_retry_status}")
        check(proc_missing_pi.poll() is None, "缺失 Pi 点击重连导致 Relay 退出")
        for marker in ("模型：未连接", "无法启动 Pi", "RELAY_PI", str(missing_pi_entry)):
            check(
                marker in missing_pi_retry_status,
                f"缺失 Pi 重连提示缺少 {marker}：{missing_pi_retry_status}",
            )
        check(ui_missing_pi.enabled(104), "缺失 Pi 重连后重连按钮不可用")
        check(server.count() == count_before_missing_pi, "缺失 Pi 场景产生本地模型请求")
        close_relay_gracefully(proc_missing_pi, ui_missing_pi, tracker, timeout=10)
        last_ui = None
        log("通过：无模型与缺失 Pi 的启动提示及重连可用性")

        succeeded = True
        log("端到端 UI 烟雾测试全部通过")
        if args.keep_temp:
            log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if not succeeded and last_ui is not None:
            try:
                log("界面最后快照：" + json.dumps(last_ui.snapshot(), ensure_ascii=False)[:8000])
            except Exception:
                pass
        if not succeeded:
            log("HTTP 请求摘要：" + json.dumps(server.snapshot(), ensure_ascii=False))
            if server.errors:
                log("模拟端错误：" + "\n".join(server.errors)[-4000:])
            log(f"临时证据保留在：{run_root}")
        for proc, window in apps:
            if proc.poll() is None:
                try:
                    if window is not None and user32.IsWindow(window.hwnd):
                        window.close()
                    proc.wait(timeout=7)
                except Exception:
                    try:
                        proc.kill()
                        proc.wait(timeout=4)
                    except Exception:
                        pass
        tracker.terminate_all_tracked()
        server.close()
        if succeeded and not args.keep_temp:
            time.sleep(0.2)
            recycle_note = recycle_owned_temp(run_root, run_id)
            if recycle_note:
                log(recycle_note)


def main() -> int:
    parser = argparse.ArgumentParser(description="Relay Pi 烟雾测试（仅 127.0.0.1 合成 SSE）")
    parser.add_argument("exe", nargs="?", help="待验收的 relay.exe 路径")
    parser.add_argument("--protocol-preflight", action="store_true", help="只预检真实 Pi + 本地模拟模型的协议")
    parser.add_argument("--preflight-extension", help="协议预检使用的 Pi 扩展路径，默认优先 src/relay.ts")
    parser.add_argument("--keep-temp", action="store_true", help="结束后保留经标记的临时目录")
    parser.add_argument("--timeout", type=float, default=90.0, help="端到端总超时秒数")
    parser.add_argument("--skip-reconnect", action="store_true", help="跳过杀掉自启 Pi 子进程后的重连检查")
    args = parser.parse_args()
    if args.protocol_preflight:
        return run_protocol_preflight(args)
    if not args.exe:
        parser.error("需要 relay.exe 路径，或使用 --protocol-preflight")
    return run_ui_test(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        log("已中断")
        sys.exit(130)
    except SmokeError as exc:
        log(f"失败：{exc}")
        sys.exit(1)

