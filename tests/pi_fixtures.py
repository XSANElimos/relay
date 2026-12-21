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
import uuid
from collections import defaultdict
from ctypes import wintypes
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable

MODEL_PROVIDER = "relay-local"
MODEL_ID = "relay-smoke-model"
MODEL_REF = f"{MODEL_PROVIDER}/{MODEL_ID}"
SESSION_ID = "relay-manager"
MODELS_PATH = Path(__file__).resolve().parents[1] / "models.md"
MODELS_PROMPT = MODELS_PATH.read_text(encoding="utf-8")
PI_DEFAULT_ROLE_PREFIX = "You are a coding assistant running inside pi"
PRODUCT_TOOLS = ["relay_present", "relay_read", "relay_save", "relay_suggest", "relay_wake"]
SYNTHETIC_PREFLIGHT_TOOLS = ["relay_present", "relay_suggest", "relay_wake"]
TEMP_OWNER = "tests/pi_fixtures.py"
TEMP_MARKER = ".relay-smoke-owned.json"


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


def wait_until(predicate: Callable[[], Any], timeout: float, description: str, interval: float = 0.05) -> Any:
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
                index=len(self.requests), path=path, headers=headers, body=body, raw=raw,
                last_user_text=last_user, last_role=last_role,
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
        self, start_index: int, timeout: float, description: str,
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
                    "index": record.index, "path": record.path, "finished": record.finished,
                    "aborted": record.aborted, "error": record.error, "last_role": record.last_role,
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
                    "唤醒消息未明确标注为非用户授权",
                )
                self._send_text(handler, record, [tokens.wake_reply + "_1", tokens.wake_reply + "_2"])
                return
            self._send_text(handler, record, [tokens.draft + "_UNEXPECTED"])
        except Exception as exc:
            try:
                self.mark_error(record, f"模拟端异常：{exc}")
            except Exception:
                pass
            raise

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
        self, handler: "_HttpHandler", record: RequestRecord, tool_name: str, arguments: dict[str, Any],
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
        "id": f"chatcmpl-relay-{record.index}", "object": "chat.completion.chunk",
        "created": int(time.time()), "model": MODEL_ID, "choices": [],
        "usage": {"prompt_tokens": 32, "completion_tokens": 8, "total_tokens": 40},
    }
    encoded = json.dumps(usage, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    return data + b"data: " + encoded + b"\n\n"


def _sse_tool_call(record: RequestRecord, tool_name: str, arguments: dict[str, Any], call_id: str) -> bytes:
    encoded_args = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
    cut = max(1, len(encoded_args) // 2)
    first = _chat_chunk(record, {"tool_calls": [{"index": 0, "id": call_id, "type": "function", "function": {"name": tool_name, "arguments": ""}}]}, None)
    second = _chat_chunk(record, {"tool_calls": [{"index": 0, "function": {"arguments": encoded_args[:cut]}}]}, None)
    third = _chat_chunk(record, {"tool_calls": [{"index": 0, "function": {"arguments": encoded_args[cut:]}}]}, None)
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
            payload = json.dumps({"object": "list", "data": [{"id": MODEL_ID, "object": "model"}]}, separators=(",", ":")).encode("utf-8")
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
                "name": "Relay Loopback Fixture", "baseUrl": base_url + "/v1",
                "api": "openai-completions", "apiKey": "loopback-only-fixture", "authHeader": False,
                "models": [{"id": MODEL_ID, "name": "Relay Loopback Smoke Model", "reasoning": False,
                    "input": ["text"], "contextWindow": 32768, "maxTokens": 2048,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}}],
            }
        }
    }
    path = agent_dir / "models.json"
    path.write_text(json.dumps(config, ensure_ascii=False, indent=2), encoding="utf-8")
    return path


def sanitized_environment() -> dict[str, str]:
    env = dict(os.environ)
    removable_suffixes = ("_API_KEY", "_APIKEY", "_AUTH_TOKEN", "_OAUTH_TOKEN", "_ACCESS_TOKEN", "_CLIENT_SECRET")
    removable_prefixes = (
        "ANTHROPIC_", "OPENAI_", "AZURE_", "AWS_", "GEMINI_", "GOOGLE_", "GROQ_", "DEEPSEEK_",
        "OPENROUTER_", "MISTRAL_", "XAI_", "TOGETHER_", "FIREWORKS_", "CEREBRAS_", "NVIDIA_",
        "MINIMAX_", "MOONSHOT_", "ZAI_", "QWEN_", "XIAOMI_", "META_", "OPENCODE_", "KIMI_", "CLOUDFLARE_",
    )
    exact_removals = {
        "PI_CODING_AGENT_DIR", "PI_CODING_AGENT_SESSION_DIR", "PI_OFFLINE", "PI_PACKAGE_DIR",
        "PI_SHARE_VIEWER_URL", "RELAY_HOME", "RELAY_WORKSPACE", "RELAY_MODEL", "NODE_OPTIONS",
        "NODE_PATH", "HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY",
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


def build_test_environment(base: dict[str, str], relay_root: Path, agent_dir: Path, child_temp: Path, workspace: Path | None = None) -> dict[str, str]:
    env = dict(base)
    child_temp.mkdir(parents=True, exist_ok=True)
    env["RELAY_HOME"] = str(relay_root)
    env["PI_CODING_AGENT_DIR"] = str(agent_dir)
    env["RELAY_MODEL"] = MODEL_REF
    if workspace is not None:
        env["RELAY_WORKSPACE"] = str(workspace)
    env["TEMP"] = str(child_temp)
    env["TMP"] = str(child_temp)
    return env


def locate_pi(base_env: dict[str, str]) -> tuple[Path, Path, str]:
    node = Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "nodejs" / "node.exe"
    if not node.exists():
        found = shutil.which("node")
        check(found is not None, "找不到 node.exe")
        node = Path(found)
    cli = Path(os.environ.get("APPDATA", "")) / "npm" / "node_modules" / "@earendil-works" / "pi-coding-agent" / "dist" / "bundle" / "cli.js"
    check(cli.exists(), f"找不到 Pi CLI：{cli}")
    probe = subprocess.run([str(node), str(cli), "--version"], env=base_env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8", errors="replace", timeout=20)
    version = (probe.stdout or probe.stderr).strip().splitlines()[-1] if (probe.stdout or probe.stderr).strip() else ""
    check(probe.returncode == 0, f"Pi --version 失败：{probe.stderr.strip()}")
    check("1.10.0" in version, f"需要 Pi 1.10.0，实际为：{version}")
    return node, cli, version


def mark_owned_temp_root(root: Path, run_id: str) -> None:
    marker = {"owner": TEMP_OWNER, "run_id": run_id, "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    (root / TEMP_MARKER).write_text(json.dumps(marker, indent=2), encoding="utf-8")


def create_temp_root(run_id: str) -> Path:
    root = Path(tempfile.mkdtemp(prefix="Relay Smoke 烟雾 "))
    mark_owned_temp_root(root, run_id)
    return root


class _ShFileOpStructW(ctypes.Structure):
    _fields_ = [
        ("hwnd", ctypes.c_void_p), ("wFunc", ctypes.c_uint), ("pFrom", ctypes.c_wchar_p),
        ("pTo", ctypes.c_wchar_p), ("fFlags", ctypes.c_ushort), ("fAnyOperationsAborted", ctypes.c_int),
        ("hNameMappings", ctypes.c_void_p), ("lpszProgressTitle", ctypes.c_wchar_p),
    ]


def recycle_owned_temp(root: Path, run_id: str) -> str:
    marker_path = root / TEMP_MARKER
    if not marker_path.exists():
        return f"未回收：缺少归属标记 {root}"
    try:
        marker = json.loads(marker_path.read_text(encoding="utf-8"))
    except Exception as exc:
        return f"未回收：归属标记不可读 {root} ({exc})"
    if marker.get("run_id") != run_id or marker.get("owner") != TEMP_OWNER:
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


kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
shell32 = ctypes.WinDLL("shell32", use_last_error=True)
ntdll = ctypes.WinDLL("ntdll", use_last_error=True)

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


@dataclass(frozen=True)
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
            rows.append(
                (
                    int(entry.th32ProcessID),
                    int(entry.th32ParentProcessID),
                    str(entry.szExeFile),
                )
            )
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


def assert_tool_inventory(
    records: list[RequestRecord],
    expected_tools: list[str] | None = None,
) -> list[str]:
    check(records, "没有捕获到任何模型请求")
    tools = records[0].body.get("tools")
    check(isinstance(tools, list), "模型请求缺少 tools 数组")
    names = sorted(
        str(tool.get("function", {}).get("name"))
        for tool in tools
        if isinstance(tool, dict) and isinstance(tool.get("function"), dict)
    )
    expected = PRODUCT_TOOLS if expected_tools is None else expected_tools
    check(names == expected, f"暴露工具不符：{names}")
    return names


def assert_models_prompt(records: list[RequestRecord]) -> None:
    expected = normalized_newlines(MODELS_PROMPT).strip()
    check(expected != "", "models.md 内容为空")
    found = False
    for record in records:
        for message in request_messages(record):
            if message.get("role") in ("system", "developer"):
                actual = normalized_newlines(message_text(message)).strip()
                check(
                    not actual.startswith(PI_DEFAULT_ROLE_PREFIX),
                    "模型请求的 system/developer 消息仍以 Pi 默认角色开头，models.md 未作为 --system-prompt 传入",
                )
                if actual.startswith(expected):
                    found = True
    check(found, "模型请求的 system/developer 消息未以完整 models.md 内容开头")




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
        expected_tools = PRODUCT_TOOLS if used_product_extension else SYNTHETIC_PREFLIGHT_TOOLS
        models_text = (repo_root / "models.md").read_text(encoding="utf-8")
        args_list = build_pi_arguments(cli, session_dir, extension_path, models_text, expected_tools)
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

        assert_tool_inventory(server.requests, expected_tools)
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
            f"协议预检完成：requests={server.count()}，tools={','.join(expected_tools)}，"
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




def build_pi_arguments(
    cli: Path,
    session_dir: Path,
    extension_path: Path,
    models_text: str,
    tools: list[str] | None = None,
) -> list[str]:
    selected_tools = PRODUCT_TOOLS if tools is None else tools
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
        ",".join(selected_tools),
        "--system-prompt",
        models_text,
        "--offline",
        "--model",
        MODEL_REF,
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description="Relay Pi 烟雾测试（仅 127.0.0.1 合成 SSE）")
    parser.add_argument("--protocol-preflight", action="store_true", help="只预检真实 Pi + 本地模拟模型的协议")
    parser.add_argument("--preflight-extension", help="协议预检使用的 Pi 扩展路径，默认优先 src/relay.ts")
    parser.add_argument("--keep-temp", action="store_true", help="结束后保留经标记的临时目录")
    parser.add_argument("--timeout", type=float, default=90.0, help="端到端总超时秒数")
    parser.add_argument("--skip-reconnect", action="store_true", help="跳过杀掉自启 Pi 子进程后的重连检查")
    args = parser.parse_args()
    if args.protocol_preflight:
        return run_protocol_preflight(args)
    parser.error("当前只保留 --protocol-preflight；Win32 GUI 驱动已移除")


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        log("已中断")
        sys.exit(130)
    except SmokeError as exc:
        log(f"失败：{exc}")
        sys.exit(1)
