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
import ctypes
import json
import struct
import subprocess
import sys
import time
import traceback
import uuid
from ctypes import wintypes
from pathlib import Path
from typing import Any


SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pi_fixtures as smoke
import ui_fixtures


FIRST_PROMPT = "展示全局工作"
SECOND_BODY_PHRASE = "先用日常入口复测"
THIRD_BODY = "只核对，不修改"

REPLY_AFTER_INITIAL = "已更新工作台。"
REPLY_AFTER_UPDATED = "修改暂停，采样继续。"
REPLY_AFTER_INVALID = "已保留当前工作台。"

VOICE_BASIS = "你更关心哪些改动已经可以先使用。"
VOICE_IMPACT = "先交代可用结果，可以减少翻找过程的负担，但不改变任务、权限或预算。"
VOICE_PROPOSAL = ui_fixtures.VOICE_PROPOSAL

CONTEXT_PREFIX = "[讨论上下文，仅定位，不代表同意执行]"
EXPECTED_ANCHOR_LABEL = f"核对日常版更新 · {ui_fixtures.BUILD_SUGGESTION}"
EXPECTED_SCREENSHOTS = (
    "empty.png",
    "initial.png",
    "updated.png",
    "narrow.png",
    "invalid.png",
)
SCALED_SCREENSHOTS = ("scaled-1.5x.png",)
EVIDENCE_OWNER = "tests/iced_smoke.py"
EVIDENCE_MARKER = ".relay-preview-owned.json"
EXPECTED_CHECKS = (
    "global_empty_view",
    "first_prompt_submitted_as_global",
    "initial_view_with_independent_proposal",
    "initial_view_composer_focused",
    "scope_draft_roundtrip",
    "second_prompt_submitted_under_quote",
    "third_prompt_draft_and_selection_ready",
    "edit_selection_composer_focused_before_reflow",
    "reflow_kept_scope_quote_draft_and_selection",
    "reflow_composer_focused_after_model_update",
    "narrow_540x760_layout",
    "third_prompt_submitted_under_quote",
    "invalid_duplicate_frame_kept_last_valid_view",
)
SCALED_CHECKS = (
    "global_empty_view",
    "scaled_1_5x_window",
)
EXPECTED_IDLE_WINDOWS = (
    "after-empty",
    "after-initial",
    "after-updated",
    "after-narrow",
    "after-invalid",
)
WIDE_LOGICAL_SIZE = (1068.0, 624.0)
NARROW_LOGICAL_SIZE = (540.0, 760.0)
RESOURCE_SAMPLE_INTERVAL = 1.0
MIN_IDLE_DURATION_MS = 2200


def fixed_ui_tokens() -> ui_fixtures.UiTokens:
    """Deterministic factory input; no random string is used as visible copy."""
    return ui_fixtures.UiTokens(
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


class IcedLocalPiServer(ui_fixtures.UiLocalPiServer):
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
                {"view": ui_fixtures.initial_view(FIXED_TOKENS)},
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
        view = ui_fixtures.updated_view(FIXED_TOKENS)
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


class _FILETIME(ctypes.Structure):
    _fields_ = [
        ("dwLowDateTime", wintypes.DWORD),
        ("dwHighDateTime", wintypes.DWORD),
    ]


class _PROCESS_MEMORY_COUNTERS(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
    ]


def _filetime_u64(value: _FILETIME) -> int:
    return (int(value.dwHighDateTime) << 32) | int(value.dwLowDateTime)


class ProcessTreeSampler:
    """Reads CPU and working-set counters for this preview and its children only."""

    def __init__(self) -> None:
        smoke.check(sys.platform == "win32", "进程计数器采样仅支持 Windows")
        self.kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self.psapi = ctypes.WinDLL("psapi", use_last_error=True)
        self.kernel32.OpenProcess.argtypes = [
            wintypes.DWORD,
            wintypes.BOOL,
            wintypes.DWORD,
        ]
        self.kernel32.OpenProcess.restype = wintypes.HANDLE
        self.kernel32.GetProcessTimes.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(_FILETIME),
            ctypes.POINTER(_FILETIME),
            ctypes.POINTER(_FILETIME),
            ctypes.POINTER(_FILETIME),
        ]
        self.kernel32.GetProcessTimes.restype = wintypes.BOOL
        self.kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
        self.kernel32.CloseHandle.restype = wintypes.BOOL
        self.psapi.GetProcessMemoryInfo.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(_PROCESS_MEMORY_COUNTERS),
            wintypes.DWORD,
        ]
        self.psapi.GetProcessMemoryInfo.restype = wintypes.BOOL

    def _query_process(self, pid: int) -> tuple[float, int] | None:
        handle = self.kernel32.OpenProcess(0x0400 | 0x0010, False, int(pid))
        if not handle:
            return None
        try:
            creation = _FILETIME()
            exit_time = _FILETIME()
            kernel = _FILETIME()
            user = _FILETIME()
            if not self.kernel32.GetProcessTimes(
                handle,
                ctypes.byref(creation),
                ctypes.byref(exit_time),
                ctypes.byref(kernel),
                ctypes.byref(user),
            ):
                return None
            counters = _PROCESS_MEMORY_COUNTERS()
            counters.cb = ctypes.sizeof(counters)
            if not self.psapi.GetProcessMemoryInfo(
                handle,
                ctypes.byref(counters),
                counters.cb,
            ):
                return None
            cpu_seconds = (_filetime_u64(kernel) + _filetime_u64(user)) / 10_000_000.0
            return cpu_seconds, int(counters.WorkingSetSize)
        finally:
            self.kernel32.CloseHandle(handle)

    def sample(
        self,
        root_pid: int,
        tracker: smoke.ProcessTracker,
    ) -> dict[str, Any]:
        try:
            descendants = tracker.refresh(root_pid)
        except Exception:
            descendants = []
        pids = [root_pid] + [info.pid for info in descendants]
        seen: set[int] = set()
        cpu_seconds = 0.0
        working_set_bytes = 0
        live_processes = 0
        for pid in pids:
            if pid in seen:
                continue
            seen.add(pid)
            result = self._query_process(pid)
            if result is None:
                continue
            cpu_seconds += result[0]
            working_set_bytes += result[1]
            live_processes += 1
        return {
            "unix_ms": int(time.time() * 1000),
            "monotonic": time.monotonic(),
            "cpu_seconds": cpu_seconds,
            "working_set_bytes": working_set_bytes,
            "processes": live_processes,
        }


def _within(child: Path, parent: Path) -> bool:
    try:
        child.resolve().relative_to(parent.resolve())
        return True
    except ValueError:
        return False


def prepare_evidence_dir(evidence_root: Path, run_id: str) -> Path:
    evidence_root.mkdir(parents=True, exist_ok=True)
    runs_dir = (evidence_root / "runs").resolve()
    runs_dir.mkdir(parents=True, exist_ok=True)
    evidence_dir = (runs_dir / run_id).resolve()
    smoke.check(_within(evidence_dir, evidence_root), "证据目录逃逸到 target/iced-evidence 之外")
    evidence_dir.mkdir(parents=False, exist_ok=False)
    marker = {
        "owner": EVIDENCE_OWNER,
        "run_id": run_id,
        "model": smoke.MODEL_REF,
        "created_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }
    (evidence_dir / EVIDENCE_MARKER).write_text(
        json.dumps(marker, ensure_ascii=False, indent=2),
        encoding="utf-8",
    )
    return evidence_dir


def assert_preview_safety_env(
    env: dict[str, str],
    run_root: Path,
    evidence_root: Path,
    evidence_dir: Path,
    run_id: str,
) -> None:
    smoke.check(env.get("RELAY_MODEL") == smoke.MODEL_REF, "RELAY_MODEL 不是隔离回环测试模型")
    smoke.check(env.get("RELAY_THEME") in ("light", "dark"), "RELAY_THEME 非 light/dark")
    smoke.check(env.get("PI_OFFLINE") == "1", "PI_OFFLINE 未设为 1")
    for key in ("RELAY_HOME", "PI_CODING_AGENT_DIR", "RELAY_EVIDENCE_DIR"):
        raw = env.get(key, "")
        smoke.check(bool(raw) and Path(raw).is_absolute(), f"{key} 必须是绝对路径")
    relay_home = Path(env["RELAY_HOME"]).resolve()
    agent_dir = Path(env["PI_CODING_AGENT_DIR"]).resolve()
    evidence = Path(env["RELAY_EVIDENCE_DIR"]).resolve()
    smoke.check(evidence == evidence_dir.resolve(), "RELAY_EVIDENCE_DIR 未指向本次独立子目录")
    smoke.check(_within(evidence, evidence_root), "RELAY_EVIDENCE_DIR 不在证据根目录内")
    smoke.check(_within(relay_home, run_root) and relay_home != run_root, "RELAY_HOME 隔离目录不符")
    smoke.check(_within(agent_dir, run_root) and agent_dir != run_root, "Pi 隔离目录不符")
    temp_marker = json.loads((run_root / ".relay-smoke-owned.json").read_text(encoding="utf-8"))
    smoke.check(temp_marker.get("run_id") == run_id, "临时根目录归属 run_id 不符")
    evidence_marker = json.loads((evidence_dir / EVIDENCE_MARKER).read_text(encoding="utf-8"))
    smoke.check(
        evidence_marker.get("owner") == EVIDENCE_OWNER
        and evidence_marker.get("run_id") == run_id
        and evidence_marker.get("model") == smoke.MODEL_REF,
        "证据目录归属标记不符",
    )


def summarize_process_window(
    samples: list[dict[str, Any]],
    start_ms: int,
    end_ms: int,
) -> dict[str, Any]:
    points = [item for item in samples if start_ms <= item["unix_ms"] <= end_ms]
    if len(points) < 2:
        return {
            "available": False,
            "samples": len(points),
            "duration_seconds": 0.0,
            "cpu_seconds": 0.0,
            "cpu_percent": 0.0,
            "average_memory_bytes": 0.0,
            "peak_memory_bytes": 0,
        }
    duration = max(0.0, points[-1]["monotonic"] - points[0]["monotonic"])
    cpu_delta = max(0.0, points[-1]["cpu_seconds"] - points[0]["cpu_seconds"])
    memory_values = [int(item["working_set_bytes"]) for item in points]
    return {
        "available": duration > 0.0,
        "samples": len(points),
        "duration_seconds": round(duration, 4),
        "cpu_seconds": round(cpu_delta, 6),
        "cpu_percent": round((cpu_delta / duration * 100.0) if duration > 0 else 0.0, 3),
        "average_memory_bytes": round(sum(memory_values) / len(memory_values), 1),
        "peak_memory_bytes": max(memory_values),
    }


def build_metrics(
    launched_unix_ms: int,
    exited_unix_ms: int,
    exit_code: int | None,
    timed_out: bool,
    samples: list[dict[str, Any]],
    timeline: dict[str, Any] | None,
) -> dict[str, Any]:
    windows: list[dict[str, Any]] = []
    if timeline and isinstance(timeline.get("idle_windows"), list):
        for window in timeline["idle_windows"]:
            if not isinstance(window, dict):
                continue
            start_ms = int(window.get("start_unix_ms", 0))
            end_ms = int(window.get("end_unix_ms", 0))
            summary = summarize_process_window(samples, start_ms, end_ms)
            windows.append(
                {
                    "name": str(window.get("name", "")),
                    "start_unix_ms": start_ms,
                    "end_unix_ms": end_ms,
                    **summary,
                }
            )
    overall = {
        "samples": len(samples),
        "duration_seconds": 0.0,
        "cpu_seconds": 0.0,
        "cpu_percent": 0.0,
        "average_memory_bytes": 0.0,
        "peak_memory_bytes": 0,
    }
    if len(samples) >= 2:
        overall = summarize_process_window(
            samples,
            int(samples[0]["unix_ms"]),
            int(samples[-1]["unix_ms"]),
        )
        overall.pop("available", None)
    return {
        "launched_unix_ms": launched_unix_ms,
        "exited_unix_ms": exited_unix_ms,
        "exit_code": exit_code,
        "timed_out": timed_out,
        "scope": "仅本次 preview 根进程及其隔离 Pi 子进程树",
        "sample_interval_seconds": RESOURCE_SAMPLE_INTERVAL,
        "idle_windows": windows,
        "overall_process_tree": overall,
    }


def tail_text(path: Path, limit: int = 4000) -> str:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return ""
    return text[-limit:]


def verify_timeline(
    evidence_dir: Path,
    run_id: str,
    dimensions: dict[str, tuple[int, int]],
    expected_mode: str,
    expected_screenshots: tuple[str, ...],
    expected_checks: tuple[str, ...],
    expected_idle_windows: tuple[str, ...],
) -> dict[str, Any]:
    path = evidence_dir / "timeline.json"
    smoke.check(path.is_file(), f"缺少预览时间线：{path}")
    try:
        timeline = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:
        raise smoke.SmokeError(f"时间线不是合法 JSON：{exc}") from exc
    smoke.check(isinstance(timeline, dict), "时间线必须是对象")
    smoke.check(timeline.get("run_id") == run_id, "时间线 run_id 与本次隔离运行不符")
    smoke.check(timeline.get("model") == smoke.MODEL_REF, "时间线模型不是回环测试模型")
    smoke.check(timeline.get("mode") == expected_mode, f"预览模式不符：{timeline.get('mode')!r}")
    smoke.check(
        timeline.get("default_font") == "Microsoft YaHei UI",
        f"默认字体与 desktop 不一致：{timeline.get('default_font')!r}",
    )
    smoke.check(timeline.get("completed") is True, "预览未标记完成")
    smoke.check(timeline.get("error") in (None, ""), f"预览时间线记录了错误：{timeline.get('error')}")
    started = timeline.get("started_unix_ms")
    window_ready = timeline.get("window_ready_unix_ms")
    finished = timeline.get("finished_unix_ms")
    smoke.check(isinstance(started, int) and started > 0, "时间线缺少启动时间")
    smoke.check(
        isinstance(window_ready, int) and window_ready >= started,
        "时间线缺少有效窗口就绪时间",
    )
    smoke.check(
        isinstance(finished, int) and finished >= window_ready,
        "时间线缺少有效结束时间",
    )

    screenshots = timeline.get("screenshots")
    smoke.check(isinstance(screenshots, dict), "时间线缺少截图记录")
    previous_time = started
    for name in expected_screenshots:
        record = screenshots.get(name)
        smoke.check(isinstance(record, dict), f"时间线缺少截图记录：{name}")
        saved = record.get("saved_unix_ms")
        smoke.check(
            isinstance(saved, int) and saved >= previous_time,
            f"截图时间顺序异常：{name}",
        )
        previous_time = saved
        physical_width = record.get("physical_width")
        physical_height = record.get("physical_height")
        smoke.check(
            (physical_width, physical_height) == dimensions[name],
            f"时间线物理尺寸与 PNG 不符：{name}",
        )
        scale = record.get("scale_factor")
        smoke.check(
            isinstance(scale, (int, float)) and scale > 0.0,
            f"截图缩放因子无效：{name}",
        )
        expected_logical = NARROW_LOGICAL_SIZE if name == "narrow.png" else WIDE_LOGICAL_SIZE
        logical_width = record.get("logical_width")
        logical_height = record.get("logical_height")
        smoke.check(
            isinstance(logical_width, (int, float))
            and isinstance(logical_height, (int, float))
            and abs(float(logical_width) - expected_logical[0]) <= 3.0
            and abs(float(logical_height) - expected_logical[1]) <= 3.0,
            f"截图像素按 DPI 还原后的逻辑尺寸不符：{name}"
            f"（{logical_width}x{logical_height}，期望 {expected_logical[0]}x{expected_logical[1]}）",
        )
    smoke.check(previous_time <= finished, "最后截图时间晚于进程结束时间")

    checks = timeline.get("checks")
    smoke.check(isinstance(checks, list), "时间线缺少行为检查记录")
    missing_checks = [name for name in expected_checks if name not in checks]
    smoke.check(not missing_checks, f"时间线缺少检查通过记录：{missing_checks}")

    idle_windows = timeline.get("idle_windows")
    smoke.check(isinstance(idle_windows, list), "时间线缺少空闲窗口记录")
    names = [window.get("name") for window in idle_windows if isinstance(window, dict)]
    smoke.check(
        names == list(expected_idle_windows),
        f"空闲窗口顺序异常：期望 {list(expected_idle_windows)}，实际 {names}",
    )
    for window in idle_windows:
        start_ms = window.get("start_unix_ms")
        end_ms = window.get("end_unix_ms")
        smoke.check(
            isinstance(start_ms, int)
            and isinstance(end_ms, int)
            and start_ms > 0
            and end_ms - start_ms >= MIN_IDLE_DURATION_MS,
            f"空闲窗口时间无效：{window}",
        )
    return timeline


def run_test(args: argparse.Namespace) -> int:
    preview_exe = Path(args.exe).expanduser().resolve()
    smoke.check(preview_exe.is_file(), f"找不到 iced 预览程序：{preview_exe}")
    scaled = args.scale == 1.5
    expected_mode = "scale-1.5x" if scaled else "normal"
    expected_screenshots = SCALED_SCREENSHOTS if scaled else EXPECTED_SCREENSHOTS
    expected_checks = SCALED_CHECKS if scaled else EXPECTED_CHECKS
    expected_idle_windows = () if scaled else EXPECTED_IDLE_WINDOWS
    repository = Path(__file__).resolve().parent.parent
    evidence_root = (repository / "target" / "iced-evidence").resolve()
    run_id = uuid.uuid4().hex
    evidence_dir = prepare_evidence_dir(evidence_root, run_id)
    run_root = smoke.create_temp_root(run_id)
    server = IcedLocalPiServer()
    tracker = smoke.ProcessTracker()
    sampler = ProcessTreeSampler()
    stdout_path = run_root / "preview.stdout.txt"
    stderr_path = run_root / "preview.stderr.txt"
    timeline_path = evidence_dir / "timeline.json"
    metrics_path = evidence_dir / "metrics.json"
    samples: list[dict[str, Any]] = []
    launched_unix_ms = 0
    exited_unix_ms = 0
    returncode: int | None = None
    timed_out = False
    metrics_written = False
    succeeded = False
    try:
        unrelated_cwd = run_root / "无关 启始 目录"
        unrelated_cwd.mkdir(parents=True, exist_ok=True)
        relay_root = run_root / "Relay Iced 数据"
        agent_dir = run_root / "Pi 隔离 配置"
        child_temp = run_root / "子 临时"
        workspace = run_root / "Relay 工作区"
        workspace.mkdir(parents=True, exist_ok=True)
        relay_root.mkdir(parents=True, exist_ok=True)
        smoke.write_models_config(agent_dir, server.base_url)
        base_env = smoke.sanitized_environment()
        base_env.pop("RELAY_THEME", None)
        base_env.pop("RELAY_PREVIEW_MODE", None)
        env = smoke.build_test_environment(base_env, relay_root, agent_dir, child_temp, workspace)
        local_app_data = run_root / "Local AppData"
        settings_path = local_app_data / "Relay" / "settings.json"
        settings_path.parent.mkdir(parents=True, exist_ok=True)
        settings_path.write_text(json.dumps({"version": 1, "initialized": True, "workspace_path": str(workspace.resolve())}), encoding="utf-8")
        env["LOCALAPPDATA"] = str(local_app_data)
        env["RELAY_THEME"] = args.theme
        if scaled:
            env["RELAY_PREVIEW_MODE"] = "scale-1.5x"
        env["PI_OFFLINE"] = "1"
        env["RELAY_EVIDENCE_DIR"] = str(evidence_dir)
        assert_preview_safety_env(env, run_root, evidence_root, evidence_dir, run_id)
        node, cli, version = smoke.locate_pi(env)
        smoke.check(node.exists() and cli.exists(), "Pi 或 Node 不可用")
        smoke.log(
            f"iced 隔离测试：preview={preview_exe}，Pi {version}，"
            f"本地端 {server.base_url}，主题 {args.theme}，缩放 {args.scale}x，证据子目录 {evidence_dir}"
        )
        smoke.log("旧证据保留在 target/iced-evidence 原位置，本次运行不删除任何既有文件")

        with stdout_path.open("wb") as stdout_file, stderr_path.open("wb") as stderr_file:
            launched_unix_ms = int(time.time() * 1000)
            launched_monotonic = time.monotonic()
            proc = subprocess.Popen(
                [str(preview_exe)],
                cwd=str(unrelated_cwd),
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=stdout_file,
                stderr=stderr_file,
            )
            deadline = launched_monotonic + args.timeout
            last_track = 0.0
            last_sample = 0.0
            while True:
                polled = proc.poll()
                if polled is not None:
                    returncode = polled
                    break
                now = time.monotonic()
                if now - last_sample >= RESOURCE_SAMPLE_INTERVAL:
                    try:
                        samples.append(sampler.sample(proc.pid, tracker))
                    except Exception:
                        pass
                    last_sample = now
                    last_track = now
                elif now - last_track >= 0.25:
                    try:
                        tracker.refresh(proc.pid)
                    except Exception:
                        pass
                    last_track = now
                if now >= deadline:
                    timed_out = True
                    try:
                        samples.append(sampler.sample(proc.pid, tracker))
                    except Exception:
                        pass
                    proc.kill()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        pass
                    returncode = proc.poll()
                    break
                time.sleep(0.04)
        exited_unix_ms = int(time.time() * 1000)

        observed_timeline: dict[str, Any] | None = None
        if timeline_path.is_file():
            try:
                loaded = json.loads(timeline_path.read_text(encoding="utf-8"))
                if isinstance(loaded, dict):
                    observed_timeline = loaded
            except Exception:
                observed_timeline = None
        metrics = build_metrics(
            launched_unix_ms,
            exited_unix_ms,
            returncode,
            timed_out,
            samples,
            observed_timeline,
        )
        metrics_path.write_text(
            json.dumps(metrics, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        metrics_written = True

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

        if scaled:
            smoke.check(server.count() == 0, f"1.5x 仅截图模式不应请求模型，实际 {server.count()}")
        else:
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
        for name in expected_screenshots:
            width, height, data = verify_png(evidence_dir / name)
            dimensions[name] = (width, height)
            contents[name] = data
            smoke.log(f"已校验预览截图：{evidence_dir / name}（{width}x{height}，{len(data)} 字节）")
        if not scaled:
            smoke.check(
                contents["empty.png"] != contents["initial.png"],
                "empty.png 与 initial.png 文件内容相同，未体现首次工作台更新",
            )
            smoke.check(
                contents["initial.png"] != contents["updated.png"],
                "initial.png 与 updated.png 文件内容完全相同，未体现重排",
            )
            narrow_scale = (
                (observed_timeline or {})
                .get("screenshots", {})
                .get("narrow.png", {})
                .get("scale_factor")
            )
            expected_narrow = (
                (
                    int(NARROW_LOGICAL_SIZE[0] * narrow_scale + 0.5),
                    int(NARROW_LOGICAL_SIZE[1] * narrow_scale + 0.5),
                )
                if isinstance(narrow_scale, (int, float)) and narrow_scale > 0
                else None
            )
            smoke.check(
                expected_narrow is not None
                and dimensions["narrow.png"] == expected_narrow
                and dimensions["narrow.png"][0] < dimensions["updated.png"][0],
                f"窄窗截图尺寸异常：narrow={dimensions['narrow.png']} expected={expected_narrow} updated={dimensions['updated.png']}",
            )

        timeline = verify_timeline(
            evidence_dir,
            run_id,
            dimensions,
            expected_mode,
            expected_screenshots,
            expected_checks,
            expected_idle_windows,
        )
        metrics = build_metrics(
            launched_unix_ms,
            exited_unix_ms,
            returncode,
            timed_out,
            samples,
            timeline,
        )
        smoke.check(
            metrics.get("sample_interval_seconds") == 1.0,
            f"资源采样间隔不是 1s：{metrics.get('sample_interval_seconds')}",
        )
        if not scaled:
            for window in metrics["idle_windows"]:
                smoke.check(
                    window.get("available") is True and int(window.get("samples", 0)) >= 2,
                    f"空闲窗口未获得 1s 轮询指标：{window}",
                )
        metrics_path.write_text(
            json.dumps(metrics, ensure_ascii=False, indent=2),
            encoding="utf-8",
        )
        smoke.log(
            f"预览启动 {timeline['started_unix_ms']}，窗口就绪 {timeline['window_ready_unix_ms']}，"
            f"结束 {timeline['finished_unix_ms']}"
        )
        for name in expected_screenshots:
            record = timeline["screenshots"][name]
            smoke.log(
                f"截图时间 {name}={record['saved_unix_ms']}，"
                f"逻辑尺寸 {record['logical_width']:.1f}x{record['logical_height']:.1f}"
            )
        for window in metrics["idle_windows"]:
            smoke.log(
                f"空闲窗口 {window['name']}：采样 {window['samples']} 次，"
                f"时长 {window['duration_seconds']:.3f}s，"
                f"CPU {window['cpu_percent']:.3f}%，"
                f"平均内存 {window['average_memory_bytes'] / (1024 * 1024):.2f} MiB，"
                f"峰值内存 {window['peak_memory_bytes'] / (1024 * 1024):.2f} MiB"
            )
        smoke.log(
            f"进程树整体：采样 {metrics['overall_process_tree']['samples']} 次，"
            f"CPU 时间 {metrics['overall_process_tree']['cpu_seconds']:.3f}s，"
            f"峰值内存 {metrics['overall_process_tree']['peak_memory_bytes'] / (1024 * 1024):.2f} MiB"
        )
        smoke.log(f"时间线与资源指标已写入：{evidence_dir}")

        smoke.log(
            f"通过：iced 预览进程自主完成 {expected_mode}；角色序列 "
            f"{server.role_sequence}，截图 {', '.join(expected_screenshots)}"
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
            if not metrics_written:
                partial_timeline = None
                if timeline_path.is_file():
                    try:
                        loaded = json.loads(timeline_path.read_text(encoding="utf-8"))
                        if isinstance(loaded, dict):
                            partial_timeline = loaded
                    except Exception:
                        partial_timeline = None
                try:
                    partial_metrics = build_metrics(
                        launched_unix_ms,
                        exited_unix_ms,
                        returncode,
                        timed_out,
                        samples,
                        partial_timeline,
                    )
                    metrics_path.write_text(
                        json.dumps(partial_metrics, ensure_ascii=False, indent=2),
                        encoding="utf-8",
                    )
                except Exception:
                    pass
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
    parser.add_argument(
        "--scale",
        type=float,
        choices=(1.0, 1.5),
        default=1.0,
        help="预览缩放：1=常态，1.5=RELAY_PREVIEW_MODE=scale-1.5x",
    )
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
