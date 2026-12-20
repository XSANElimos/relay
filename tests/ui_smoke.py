#!/usr/bin/env python3
"""Relay painted workbench smoke test using only an isolated loopback Pi."""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import shutil
import struct
import sys
import threading
import time
import traceback
import uuid
import zlib
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable
from ctypes import wintypes


SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pi_smoke as smoke


FORBIDDEN_VISIBLE_WORDS = ("模拟", "示例", "演示", "原型")
VOICE_PROPOSAL = "以后我汇报时，先告诉你哪些改动已经能用，再说我做了什么。你觉得呢？"
BUILD_SUGGESTION = "先用你平时的入口复测。"
BUILD_QUOTE = (
    'Quote { workspace: "BLTINC", id: "build", '
    f'label: "核对日常版更新 · {BUILD_SUGGESTION}" }}'
)


@dataclass(frozen=True)
class UiTokens:
    nonce: str
    initial_prompt: str
    voice_basis: str
    voice_impact: str
    voice_proposal: str
    scope_draft: str
    quote_draft: str
    selection_needle: str
    updated_reply: str
    anchor_reply: str
    restore_prompt: str
    restore_title: str
    restore_reply: str
    invalid_prompt: str
    invalid_ack: str
    ordinary_prompt: str
    ordinary_reply: str

    @classmethod
    def create(cls) -> "UiTokens":
        nonce = uuid.uuid4().hex[:8].upper()
        return cls(
            nonce=nonce,
            initial_prompt=f"整理当前工作台_{nonce}",
            voice_basis="你更关心哪些改动已经可以先使用。",
            voice_impact="先交代可用结果，可以减少翻找过程的负担，但不改变任务、权限或预算。",
            voice_proposal=VOICE_PROPOSAL,
            scope_draft=f"核对日常版项目草稿_{nonce}",
            quote_draft=f"请按正常入口复测这个版本_{nonce}，再继续。",
            selection_needle="正常入口复测",
            updated_reply=f"已调整呈现并保留相机草稿_{nonce}",
            anchor_reply=f"已收到带引用的复测要求_{nonce}",
            restore_prompt=f"保留当前工作台_{nonce}",
            restore_title=f"重开仍保留的工作_{nonce}",
            restore_reply=f"当前呈现已保留_{nonce}",
            invalid_prompt=f"再更新一次工作台_{nonce}",
            invalid_ack=f"已处理这次输入_{nonce}",
            ordinary_prompt=f"继续普通交流_{nonce}",
            ordinary_reply=f"普通回复不改变工作台_{nonce}",
        )


def initial_view(tokens: UiTokens) -> dict[str, Any]:
    return {
        "position": "end",
        "placeholder": "跟 Relay 说…",
        "nodes": [
            {
                "kind": "columns",
                "children": [
                    {
                        "kind": "section",
                        "title": "在做",
                        "dense": False,
                        "entries": [
                            {
                                "id": "build",
                                "workspace": "BLTINC",
                                "title": "核对日常版更新",
                                "text": "三项修复都通过了局部测试，日常版还没更新。",
                                "active": True,
                                "proposal": False,
                                "suggestion": BUILD_SUGGESTION,
                                "links": [
                                    {
                                        "id": "release",
                                        "label": "日常版更新 · Pi CLI",
                                    },
                                    {
                                        "id": "missing-legacy",
                                        "label": "旧版发布记录 · 已不可达",
                                    },
                                ],
                            },
                            {
                                "id": "focus",
                                "workspace": "Relay",
                                "title": "修复首次唤起时丢字",
                                "text": "已复现，正在检查输入框获得焦点的时机。",
                                "active": True,
                                "links": [
                                    {
                                        "id": "assist",
                                        "label": "唤起焦点 · Codex GUI",
                                    }
                                ],
                            },
                            {
                                "id": "camera",
                                "workspace": "BLTINC",
                                "title": "排查切换相机时的停顿",
                                "text": "保留了草稿。修改暂停，采样继续。",
                                "active": True,
                                "links": [
                                    {
                                        "id": "camera",
                                        "label": "相机草稿 · Codex GUI",
                                    },
                                    {
                                        "id": "observe",
                                        "label": "相机采样 · Pi CLI",
                                    },
                                ],
                            },
                        ],
                    },
                    {
                        "kind": "section",
                        "title": "待办",
                        "dense": False,
                        "entries": [
                            {
                                "id": "review",
                                "workspace": "BLTINC",
                                "title": "确认报告里的单位",
                            },
                            {
                                "id": "display",
                                "workspace": "Relay",
                                "title": "试一下双屏唤起",
                                "text": "",
                            },
                        ],
                    },
                ],
            }
        ],
    }


def updated_view(tokens: UiTokens) -> dict[str, Any]:
    return {
        "position": "start",
        "placeholder": "你想让我再看看什么？",
        "nodes": [
            {
                "kind": "text",
                "text": "你让我保留的相机草稿还在。采样照常进行，没有继续修改。",
            },
            {
                "kind": "section",
                "title": "在做",
                "dense": True,
                "entries": [
                    {
                        "id": "camera",
                        "workspace": "BLTINC",
                        "title": "排查切换相机时的停顿",
                        "text": "修改暂停，仍在采样。",
                        "active": True,
                        "links": [
                            {"id": "camera", "label": "相机草稿 · Codex GUI"},
                            {"id": "observe", "label": "相机采样 · Pi CLI"},
                        ],
                    },
                    {
                        "id": "build",
                        "workspace": "BLTINC",
                        "title": "核对日常版更新",
                        "text": "日常版还没更新。",
                        "active": True,
                        "suggestion": BUILD_SUGGESTION,
                        "links": [
                            {"id": "release", "label": "日常版更新 · Pi CLI"},
                            {"id": "missing-legacy", "label": "旧版发布记录 · 已不可达"},
                        ],
                    },
                    {
                        "id": "focus",
                        "workspace": "Relay",
                        "title": "修复首次唤起时丢字",
                        "active": True,
                        "links": [
                            {"id": "assist", "label": "唤起焦点 · Codex GUI"},
                        ],
                    },
                ],
            },
            {
                "kind": "section",
                "title": "待办",
                "dense": True,
                "entries": [
                    {
                        "id": "review",
                        "workspace": "BLTINC",
                        "title": "确认报告里的单位",
                    },
                    {
                        "id": "display",
                        "workspace": "Relay",
                        "title": "试一下双屏唤起",
                    },
                ],
            },
        ],
    }


def restore_view(tokens: UiTokens) -> dict[str, Any]:
    return {
        "position": "end",
        "placeholder": "继续处理手头的工作…",
        "nodes": [
            {
                "kind": "text",
                "text": "已有工作原样保留，普通对话没有改动当前呈现。",
            },
            {
                "kind": "section",
                "title": "当前工作",
                "entries": [
                    {
                        "id": "reopen-build",
                        "workspace": "BLTINC",
                        "title": tokens.restore_title,
                        "text": "重新打开后仍应回到这一帧。",
                        "active": True,
                        "suggestion": "继续核对恢复后的工作。",
                        "links": [
                            {"id": "release", "label": "日常版更新 · Pi CLI"},
                        ],
                    },
                    {
                        "id": "reopen-relay",
                        "workspace": "Relay",
                        "title": "恢复后的提醒",
                        "text": "作用范围和引用不会随界面更新改变。",
                    },
                ],
            },
        ],
    }


def invalid_present_calls(prefix: str, nonce: str) -> list[tuple[str, str, dict[str, Any]]]:
    base_item = {"id": "invalid-a", "workspace": "BLTINC", "title": "不应出现"}
    invalid_views = [
        {
            "nodes": [
                {
                    "kind": "section",
                    "title": "不应出现",
                    "entries": [base_item, {**base_item, "title": "重复编号"}],
                }
            ]
        },
        {
            "nodes": [
                {
                    "kind": "section",
                    "title": "不应出现",
                    "entries": [
                        {
                            "id": "host:forged",
                            "workspace": "",
                            "title": "禁止的宿主前缀",
                        }
                    ],
                }
            ]
        },
        {
            "nodes": [
                {
                    "kind": "section",
                    "title": "不应出现",
                    "entries": [
                        {
                            "id": "invalid-proposal",
                            "workspace": "",
                            "title": "不应出现",
                            "proposal": True,
                            "active": True,
                            "suggestion": "不应出现",
                            "links": [{"id": "bad", "label": "不应出现"}],
                        }
                    ],
                }
            ]
        },
    ]
    return [
        (
            f"call_{prefix}_{index}_{nonce}",
            "relay_present",
            {"view": view},
        )
        for index, view in enumerate(invalid_views)
    ]


class UiLocalPiServer(smoke.LocalPiServer):
    def __init__(self, tokens: UiTokens) -> None:
        self.ui_tokens = tokens
        self.dispatched = 0
        self.release_second = threading.Event()
        super().__init__(smoke.Tokens.create())
        self.events["second_blocked"] = threading.Event()
        self.events["release_second"] = self.release_second

    def wait_dispatched(self, minimum: int, timeout: float, description: str) -> None:
        def ready() -> bool:
            with self.condition:
                return self.dispatched >= minimum

        smoke.wait_until(ready, timeout, description, 0.03)

    def _send_tool_calls(
        self,
        handler: smoke._HttpHandler,
        record: smoke.RequestRecord,
        calls: list[tuple[str, str, dict[str, Any]]],
        started: bool = False,
    ) -> bool:
        if not started and not handler._write_sse(record, smoke._sse_start(record)):
            return False
        opening = [
            {
                "index": index,
                "id": call_id,
                "type": "function",
                "function": {"name": name, "arguments": ""},
            }
            for index, (call_id, name, _arguments) in enumerate(calls)
        ]
        if not handler._write_sse(record, smoke._chat_chunk(record, {"tool_calls": opening}, None)):
            return False
        for index, (_call_id, _name, arguments) in enumerate(calls):
            encoded = json.dumps(arguments, ensure_ascii=False, separators=(",", ":"))
            for offset in range(0, len(encoded), 3072):
                part = encoded[offset : offset + 3072]
                chunk = smoke._chat_chunk(
                    record,
                    {"tool_calls": [{"index": index, "function": {"arguments": part}}]},
                    None,
                )
                if not handler._write_sse(record, chunk):
                    return False
        if not handler._write_sse(record, smoke._sse_finish(record, "tool_calls")):
            return False
        handler._write_sse(record, b"data: [DONE]\n\n")
        return True

    def _serve_blocked_second(
        self,
        handler: smoke._HttpHandler,
        record: smoke.RequestRecord,
    ) -> None:
        if not handler._write_sse(record, smoke._sse_start(record)):
            self.mark_finished(record, aborted=True)
            return
        self.events["second_blocked"].set()
        while not self.closing and not self.release_second.wait(0.08):
            try:
                handler.wfile.write(b": relay-ui-hold\n\n")
                handler.wfile.flush()
            except OSError:
                self.mark_finished(record, aborted=True)
                return
        if self.closing:
            self.mark_finished(record, aborted=True)
            return
        calls = [
            (
                f"call_present_updated_{self.ui_tokens.nonce}",
                "relay_present",
                {"view": updated_view(self.ui_tokens)},
            )
        ]
        ok = self._send_tool_calls(handler, record, calls, started=True)
        self.mark_finished(record, aborted=not ok)

    def dispatch(self, handler: smoke._HttpHandler, record: smoke.RequestRecord) -> None:
        tokens = self.ui_tokens
        with self.condition:
            self.dispatched += 1
            step = self.dispatched
            self.condition.notify_all()
        try:
            if step == 1:
                smoke.check(
                    tokens.initial_prompt in record.last_user_text,
                    "首个模型请求未携带初始工作台提示",
                )
                calls = [
                    (
                        f"call_present_initial_{tokens.nonce}",
                        "relay_present",
                        {"view": initial_view(tokens)},
                    ),
                    (
                        f"call_suggest_voice_{tokens.nonce}",
                        "relay_suggest",
                        {
                            "basis": tokens.voice_basis,
                            "impact": tokens.voice_impact,
                            "proposal": tokens.voice_proposal,
                        },
                    ),
                ]
                ok = self._send_tool_calls(handler, record, calls)
                self.mark_finished(record, aborted=not ok)
                return
            if step == 2:
                smoke.check(
                    f"call_present_initial_{tokens.nonce}" in record.raw
                    and f"call_suggest_voice_{tokens.nonce}" in record.raw,
                    "第二次模型请求未包含 relay_present 与 relay_suggest 工具结果",
                )
                self._serve_blocked_second(handler, record)
                return
            if step == 3:
                smoke.check(
                    f"call_present_updated_{tokens.nonce}" in record.raw,
                    "第三次模型请求未包含更新后的 relay_present 结果",
                )
                self._send_text(handler, record, [tokens.updated_reply])
                return
            if step == 4:
                smoke.check(
                    tokens.quote_draft in record.last_user_text
                    and '"workspace":"BLTINC"' in record.last_user_text
                    and '"id":"build"' in record.last_user_text,
                    "提交请求未携带引用草稿与稳定锚点",
                )
                calls = invalid_present_calls("invalid_anchor", tokens.nonce)
                ok = self._send_tool_calls(handler, record, calls)
                self.mark_finished(record, aborted=not ok)
                return
            if step == 5:
                smoke.check(
                    f"call_invalid_anchor_0_{tokens.nonce}" in record.raw,
                    "无效更新后的模型请求缺少对应工具结果",
                )
                self._send_text(handler, record, [tokens.anchor_reply])
                return
            if step == 6:
                smoke.check(
                    tokens.restore_prompt in record.last_user_text,
                    "恢复帧请求未携带预期用户输入",
                )
                calls = [
                    (
                        f"call_present_restore_{tokens.nonce}",
                        "relay_present",
                        {"view": restore_view(tokens)},
                    )
                ]
                ok = self._send_tool_calls(handler, record, calls)
                self.mark_finished(record, aborted=not ok)
                return
            if step == 7:
                smoke.check(
                    f"call_present_restore_{tokens.nonce}" in record.raw,
                    "恢复帧后的模型请求缺少工具结果",
                )
                self._send_text(handler, record, [tokens.restore_reply])
                return
            if step == 8:
                smoke.check(
                    tokens.invalid_prompt in record.last_user_text,
                    "无效更新验证请求未携带预期输入",
                )
                calls = invalid_present_calls("invalid_restore", tokens.nonce)
                ok = self._send_tool_calls(handler, record, calls)
                self.mark_finished(record, aborted=not ok)
                return
            if step == 9:
                smoke.check(
                    f"call_invalid_restore_0_{tokens.nonce}" in record.raw,
                    "恢复后的无效更新缺少对应工具结果",
                )
                self._send_text(handler, record, [tokens.invalid_ack])
                return
            if step == 10:
                smoke.check(
                    tokens.ordinary_prompt in record.last_user_text,
                    "普通对话请求未携带预期输入",
                )
                self._send_text(handler, record, [tokens.ordinary_reply])
                return
            raise smoke.SmokeError(f"收到意外模型请求 #{step}")
        except Exception as exc:
            detail = f"请求 #{record.index} 处理失败：{exc}\n{traceback.format_exc()}"
            self.mark_error(record, detail)
            try:
                handler._write_sse(record, b"data: [DONE]\n\n")
            except Exception:
                pass


HDC = ctypes.c_void_p
HGDIOBJ = ctypes.c_void_p
HBITMAP = ctypes.c_void_p
user32 = smoke.user32
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)


class _GUITHREADINFO(ctypes.Structure):
    _fields_ = [
        ("cbSize", wintypes.DWORD),
        ("flags", wintypes.DWORD),
        ("hwndActive", wintypes.HWND),
        ("hwndFocus", wintypes.HWND),
        ("hwndCapture", wintypes.HWND),
        ("hwndMenuOwner", wintypes.HWND),
        ("hwndMoveSize", wintypes.HWND),
        ("hwndCaret", wintypes.HWND),
        ("rcCaret", wintypes.RECT),
    ]


class _BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


class _RGBQUAD(ctypes.Structure):
    _fields_ = [
        ("rgbBlue", ctypes.c_ubyte),
        ("rgbGreen", ctypes.c_ubyte),
        ("rgbRed", ctypes.c_ubyte),
        ("rgbReserved", ctypes.c_ubyte),
    ]


class _BITMAPINFO(ctypes.Structure):
    _fields_ = [
        ("bmiHeader", _BITMAPINFOHEADER),
        ("bmiColors", _RGBQUAD * 1),
    ]


user32.GetClientRect.argtypes = [smoke.HWND, ctypes.POINTER(wintypes.RECT)]
user32.GetClientRect.restype = wintypes.BOOL
user32.GetWindowRect.argtypes = [smoke.HWND, ctypes.POINTER(wintypes.RECT)]
user32.GetWindowRect.restype = wintypes.BOOL
user32.ScreenToClient.argtypes = [smoke.HWND, ctypes.POINTER(wintypes.POINT)]
user32.ScreenToClient.restype = wintypes.BOOL
user32.GetDpiForWindow.argtypes = [smoke.HWND]
user32.GetDpiForWindow.restype = wintypes.UINT
user32.GetDC.argtypes = [smoke.HWND]
user32.GetDC.restype = HDC
user32.ReleaseDC.argtypes = [smoke.HWND, HDC]
user32.ReleaseDC.restype = ctypes.c_int
user32.PrintWindow.argtypes = [smoke.HWND, HDC, wintypes.UINT]
user32.PrintWindow.restype = wintypes.BOOL
user32.GetGUIThreadInfo.argtypes = [wintypes.DWORD, ctypes.POINTER(_GUITHREADINFO)]
user32.GetGUIThreadInfo.restype = wintypes.BOOL
user32.PostMessageW.argtypes = [smoke.HWND, smoke.UINT, smoke.WPARAM, smoke.LPARAM]
user32.PostMessageW.restype = wintypes.BOOL
user32.SetWindowPos.argtypes = [
    smoke.HWND,
    smoke.HWND,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    smoke.UINT,
]
user32.SetWindowPos.restype = wintypes.BOOL

gdi32.CreateCompatibleDC.argtypes = [HDC]
gdi32.CreateCompatibleDC.restype = HDC
gdi32.DeleteDC.argtypes = [HDC]
gdi32.DeleteDC.restype = wintypes.BOOL
gdi32.SelectObject.argtypes = [HDC, HGDIOBJ]
gdi32.SelectObject.restype = HGDIOBJ
gdi32.DeleteObject.argtypes = [HGDIOBJ]
gdi32.DeleteObject.restype = wintypes.BOOL
gdi32.CreateDIBSection.argtypes = [
    HDC,
    ctypes.POINTER(_BITMAPINFO),
    wintypes.UINT,
    ctypes.POINTER(ctypes.c_void_p),
    wintypes.HANDLE,
    wintypes.DWORD,
]
gdi32.CreateDIBSection.restype = HBITMAP
gdi32.GdiFlush.argtypes = []
gdi32.GdiFlush.restype = wintypes.BOOL

PW_CLIENTONLY = 0x00000001
PW_RENDERFULLCONTENT = 0x00000002
WM_PRINT = 0x0317
PRF_CLIENT = 0x00000004
PRF_ERASEBKGND = 0x00000008
PRF_CHILDREN = 0x00000010
PRF_OWNED = 0x00000020
DIB_RGB_COLORS = 0
BI_RGB = 0
SCOPE_MENU_ID = 1900
LB_GETITEMRECT = 0x0198
SWP_NOMOVE = 0x0002
SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010
WIDE_LOGICAL_WIDTH = 1100
WIDE_LOGICAL_HEIGHT = 820


def scaled(value: int, dpi: int) -> int:
    dpi_value = max(int(dpi), 96)
    return (value * dpi_value + 48) // 96


def client_size(hwnd: smoke.HWND) -> tuple[int, int]:
    rect = wintypes.RECT()
    smoke.check(bool(user32.GetClientRect(hwnd, ctypes.byref(rect))), "GetClientRect 失败")
    return max(0, int(rect.right - rect.left)), max(0, int(rect.bottom - rect.top))


def control_rect_in_client(parent: smoke.HWND, control: smoke.HWND) -> tuple[int, int, int, int]:
    rect = wintypes.RECT()
    smoke.check(bool(user32.GetWindowRect(control, ctypes.byref(rect))), "GetWindowRect 失败")
    origin = wintypes.POINT(rect.left, rect.top)
    smoke.check(bool(user32.ScreenToClient(parent, ctypes.byref(origin))), "ScreenToClient 失败")
    return (
        int(origin.x),
        int(origin.y),
        int(origin.x + rect.right - rect.left),
        int(origin.y + rect.bottom - rect.top),
    )


def resize_client(
    ui: smoke.RelayWindow,
    logical_width: int,
    logical_height: int,
    dpi: int,
    timeout: float,
    description: str,
) -> tuple[int, int]:
    target_width = scaled(logical_width, dpi)
    target_height = scaled(logical_height, dpi)
    for _ in range(4):
        client_width, client_height = client_size(ui.hwnd)
        if client_width >= target_width and client_height >= target_height:
            break
        outer = wintypes.RECT()
        smoke.check(bool(user32.GetWindowRect(ui.hwnd, ctypes.byref(outer))), "GetWindowRect 失败")
        outer_width = max(1, int(outer.right - outer.left))
        outer_height = max(1, int(outer.bottom - outer.top))
        border_width = max(0, outer_width - client_width)
        border_height = max(0, outer_height - client_height)
        smoke.check(
            bool(
                user32.SetWindowPos(
                    ui.hwnd,
                    None,
                    0,
                    0,
                    target_width + border_width,
                    target_height + border_height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            ),
            f"SetWindowPos 调整客户区失败：目标 {target_width}x{target_height}",
        )
        time.sleep(0.08)
    width, height = client_size(ui.hwnd)
    smoke.check(
        width >= target_width and height >= target_height,
        f"{description} 未达到目标客户区：实际 {width}x{height}，"
        f"目标 {target_width}x{target_height}（DPI={dpi}，逻辑 {logical_width}x{logical_height}）",
    )

    def layout_ready() -> list[Hit] | None:
        current_width, current_height = client_size(ui.hwnd)
        if current_width < target_width or current_height < target_height:
            return None
        hits = accessible_hits(ui)
        input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
        if (
            input_rect[0] < 0
            or input_rect[1] < 0
            or input_rect[2] > current_width
            or input_rect[3] > current_height
        ):
            return None
        return hits

    smoke.wait_until(layout_ready, timeout, description, 0.06)
    return width, height


def _sample_unique_colors(raw: bytes, limit: int = 12000) -> int:
    colors: set[bytes] = set()
    stride = max(4, (len(raw) // max(1, limit)) // 4 * 4)
    for offset in range(0, len(raw) - 3, stride):
        colors.add(raw[offset : offset + 3])
        if len(colors) > 256:
            break
    return len(colors)


def capture_raw(hwnd: smoke.HWND) -> tuple[int, int, bytes]:
    width, height = client_size(hwnd)
    smoke.check(width > 0 and height > 0, f"客户区尺寸无效：{width}x{height}")
    screen_dc = user32.GetDC(hwnd)
    smoke.check(bool(screen_dc), "GetDC 失败")
    mem_dc = gdi32.CreateCompatibleDC(screen_dc)
    smoke.check(bool(mem_dc), "CreateCompatibleDC 失败")
    bitmap = HBITMAP()
    old = HGDIOBJ()
    bits = ctypes.c_void_p()
    try:
        info = _BITMAPINFO()
        info.bmiHeader.biSize = ctypes.sizeof(_BITMAPINFOHEADER)
        info.bmiHeader.biWidth = width
        info.bmiHeader.biHeight = -height
        info.bmiHeader.biPlanes = 1
        info.bmiHeader.biBitCount = 32
        info.bmiHeader.biCompression = BI_RGB
        bitmap = gdi32.CreateDIBSection(
            screen_dc,
            ctypes.byref(info),
            DIB_RGB_COLORS,
            ctypes.byref(bits),
            None,
            0,
        )
        smoke.check(bool(bitmap) and bool(bits.value), "CreateDIBSection 失败")
        old = gdi32.SelectObject(mem_dc, bitmap)
        printed = bool(
            user32.PrintWindow(hwnd, mem_dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT)
        )
        gdi32.GdiFlush()
        raw = ctypes.string_at(bits.value, width * height * 4)
        if not printed or _sample_unique_colors(raw) < 4:
            ctypes.memset(bits.value, 0, width * height * 4)
            flags = PRF_CLIENT | PRF_CHILDREN | PRF_ERASEBKGND | PRF_OWNED
            smoke.smto(hwnd, WM_PRINT, smoke.handle_value(mem_dc), flags, 8000)
            gdi32.GdiFlush()
            raw = ctypes.string_at(bits.value, width * height * 4)
        return width, height, raw
    finally:
        if old:
            gdi32.SelectObject(mem_dc, old)
        if bitmap:
            gdi32.DeleteObject(bitmap)
        gdi32.DeleteDC(mem_dc)
        user32.ReleaseDC(hwnd, screen_dc)


def _png_chunk(kind: bytes, payload: bytes) -> bytes:
    return (
        struct.pack(">I", len(payload))
        + kind
        + payload
        + struct.pack(">I", zlib.crc32(kind + payload) & 0xFFFFFFFF)
    )


def encode_png(raw: bytes, width: int, height: int) -> bytes:
    smoke.check(len(raw) == width * height * 4, "DIB 像素长度不符")
    scanlines = bytearray()
    stride = width * 4
    for row_index in range(height):
        row = raw[row_index * stride : (row_index + 1) * stride]
        scanlines.append(0)
        rgb = bytearray(width * 3)
        rgb[0::3] = row[2::4]
        rgb[1::3] = row[1::4]
        rgb[2::3] = row[0::4]
        scanlines.extend(rgb)
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", header)
        + _png_chunk(b"IDAT", zlib.compress(bytes(scanlines), 6))
        + _png_chunk(b"IEND", b"")
    )


def save_png(path: Path, width: int, height: int, raw: bytes) -> None:
    data = encode_png(raw, width, height)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    temporary.write_bytes(data)
    os.replace(temporary, path)


@dataclass(frozen=True)
class Hit:
    control_id: int
    hwnd: int
    text: str
    rect: tuple[int, int, int, int]

    @property
    def variant(self) -> str:
        value = self.text
        for separator in ("(", " ", "{"):
            if separator in value:
                value = value.split(separator, 1)[0]
        return value.strip()


def accessible_hits(ui: smoke.RelayWindow) -> list[Hit]:
    found: list[tuple[int, int]] = []

    @smoke.WNDENUMPROC
    def callback(child: smoke.HWND, _lparam: int) -> bool:
        child_handle = smoke.handle_value(child)
        control_id = int(user32.GetDlgCtrlID(child_handle))
        if control_id >= 2000:
            found.append((control_id, child_handle))
        return True

    smoke.check(bool(user32.EnumChildWindows(ui.hwnd, callback, 0)), "枚举可访问性子窗口失败")
    found.sort()
    ids = [control_id for control_id, _handle in found]
    smoke.check(
        ids == list(range(2000, 2000 + len(ids))),
        f"可访问性子窗口 ID 未从 2000 连续递增：{ids[:20]}",
    )
    hits: list[Hit] = []
    for control_id, child_handle in found:
        direct = smoke.handle_value(user32.GetDlgItem(ui.hwnd, control_id))
        smoke.check(direct == child_handle, f"GetDlgItem 未返回可访问性窗口 {control_id}")
        smoke.check(smoke.window_class(child_handle).lower() == "static", f"{control_id} 不是 STATIC")
        text = smoke.read_control_text(child_handle)
        smoke.check(bool(text), f"可访问性窗口 {control_id} 文本为空")
        rect = control_rect_in_client(ui.hwnd, child_handle)
        smoke.check(
            rect[2] > rect[0] and rect[3] > rect[1],
            f"可访问性窗口 {control_id} 尺寸无效：{rect}",
        )
        hits.append(Hit(control_id, child_handle, text, rect))
    return hits


def log_hits(hits: list[Hit]) -> None:
    smoke.log("可访问性命中：" + " | ".join(hit.text for hit in hits[:24]))


def wait_initial_hits(
    ui: smoke.RelayWindow,
    timeout: float,
) -> list[Hit]:
    def ready() -> list[Hit] | None:
        hits = accessible_hits(ui)
        texts = [hit.text for hit in hits]
        if BUILD_QUOTE not in texts:
            return None
        if not any("host:" in text for text in texts):
            return None
        if not any(VOICE_PROPOSAL in text for text in texts):
            return None
        if not any(hit.variant == "PickScope" for hit in hits):
            return None
        required_fragments = (
            'id: "release"',
            'id: "missing-legacy"',
            'id: "assist"',
            'id: "camera"',
            'id: "observe"',
            'Scope("BLTINC")',
            'Scope("Relay")',
        )
        if not all(any(fragment in text for text in texts) for fragment in required_fragments):
            return None
        return hits

    return smoke.wait_until(ready, timeout, "初始 V4 工作台呈现及可访问性命中", 0.08)


def assert_initial_hits(hits: list[Hit], ui: smoke.RelayWindow) -> None:
    for hit in hits:
        for word in FORBIDDEN_VISIBLE_WORDS:
            smoke.check(word not in hit.text, f"界面出现禁用字眼「{word}」：{hit.text}")
    exact_quote = [hit for hit in hits if hit.text == BUILD_QUOTE]
    smoke.check(len(exact_quote) == 1, f"任务内建议 Quote 命中数量异常：{[h.text for h in exact_quote]}")
    host_hits = [hit for hit in hits if "host:" in hit.text]
    smoke.check(len(host_hits) == 1, f"独立主动建议未恰好出现一次：{[h.text for h in host_hits]}")
    smoke.check(
        any(VOICE_PROPOSAL in hit.text for hit in hits),
        "独立主动建议文字未显示",
    )
    camera_links = [hit for hit in hits if hit.variant == "External" and 'id: "camera"' in hit.text]
    observe_links = [hit for hit in hits if hit.variant == "External" and 'id: "observe"' in hit.text]
    smoke.check(len(camera_links) == 1 and len(observe_links) == 1, "相机任务的两个不同目的会话未同时显示")
    smoke.check("相机草稿" in camera_links[0].text and "相机采样" in observe_links[0].text, "外部会话目的标签不清晰")
    missing = [hit for hit in hits if 'id: "missing-legacy"' in hit.text]
    smoke.check(len(missing) == 1 and "已不可达" in missing[0].text, "不可达外部会话未显示")
    width, height = client_size(ui.hwnd)
    input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
    smoke.check(
        input_rect[0] >= 0 and input_rect[1] >= 0 and input_rect[2] <= width and input_rect[3] <= height,
        f"原生输入框超出客户区：{input_rect} / {width}x{height}",
    )


WM_MOUSEMOVE = 0x0200
WM_LBUTTONDOWN = 0x0201
WM_LBUTTONUP = 0x0202
MK_LBUTTON = 0x0001
EM_GETSEL = 0x00B0
EM_SETSEL = 0x00B1


def find_visible_hit(
    ui: smoke.RelayWindow,
    hits: list[Hit],
    predicate: Callable[[Hit], bool],
    description: str,
) -> Hit:
    width, height = client_size(ui.hwnd)
    matches = [
        hit
        for hit in hits
        if predicate(hit)
        and hit.rect[0] >= 0
        and hit.rect[1] >= 0
        and hit.rect[2] <= width
        and hit.rect[3] <= height
        and hit.rect[0] < hit.rect[2]
        and hit.rect[1] < hit.rect[3]
    ]
    smoke.check(matches, f"找不到可见可访问性命中：{description}")
    return matches[0]


def click_hit(ui: smoke.RelayWindow, hit: Hit) -> None:
    width, height = client_size(ui.hwnd)
    x = (hit.rect[0] + hit.rect[2]) // 2
    y = (hit.rect[1] + hit.rect[3]) // 2
    smoke.check(0 <= x < width and 0 <= y < height, f"命中不在客户区内：{hit.text} {hit.rect}")
    lparam = (x & 0xFFFF) | ((y & 0xFFFF) << 16)
    smoke.smto(ui.hwnd, WM_MOUSEMOVE, 0, lparam, 5000)
    smoke.smto(ui.hwnd, WM_LBUTTONDOWN, MK_LBUTTON, lparam, 5000)
    smoke.smto(ui.hwnd, WM_LBUTTONUP, 0, lparam, 5000)


def open_scope_menu(
    ui: smoke.RelayWindow,
    timeout: float,
    description: str,
) -> smoke.HWND:
    hits = accessible_hits(ui)
    pick = find_visible_hit(
        ui,
        hits,
        lambda hit: hit.variant == "PickScope",
        "工作区选择器 PickScope",
    )
    click_hit(ui, pick)

    def menu_ready() -> smoke.HWND | None:
        menu = smoke.find_control(ui.hwnd, SCOPE_MENU_ID)
        if menu is None or not user32.IsWindow(menu):
            return None
        if not smoke.read_control_text(menu).splitlines():
            return None
        return menu

    return smoke.wait_until(menu_ready, timeout, description, 0.04)


def choose_scope_in_menu(
    ui: smoke.RelayWindow,
    menu: smoke.HWND,
    label: str,
    timeout: float,
    description: str,
) -> list[str]:
    labels = smoke.read_control_text(menu).splitlines()
    smoke.check(label in labels, f"工作区选择菜单缺少「{label}」：{labels}")
    index = labels.index(label)
    item_rect = wintypes.RECT()
    result = smoke.smto(menu, LB_GETITEMRECT, index, ctypes.addressof(item_rect), 3000)
    smoke.check(result != 0, f"LB_GETITEMRECT 失败：{label} #{index}")
    x = (int(item_rect.left) + int(item_rect.right)) // 2
    y = (int(item_rect.top) + int(item_rect.bottom)) // 2
    lparam = (x & 0xFFFF) | ((y & 0xFFFF) << 16)
    smoke.check(
        bool(user32.PostMessageW(menu, WM_LBUTTONDOWN, MK_LBUTTON, lparam)),
        f"投递工作区菜单按下消息失败：{label}",
    )
    smoke.check(
        bool(user32.PostMessageW(menu, WM_LBUTTONUP, 0, lparam)),
        f"投递工作区菜单抬起消息失败：{label}",
    )
    smoke.wait_until(
        lambda: not bool(user32.IsWindow(menu)),
        timeout,
        description,
        0.04,
    )
    return labels


def switch_scope_via_picker(
    ui: smoke.RelayWindow,
    label: str,
    timeout: float,
    description: str,
    expected_labels: tuple[str, ...] | None = None,
) -> list[str]:
    menu = open_scope_menu(ui, timeout, f"{description}：打开 PickScope 菜单")
    labels = smoke.read_control_text(menu).splitlines()
    if expected_labels is not None:
        smoke.check(
            tuple(labels) == expected_labels,
            f"工作区选择菜单项不符：{labels}，预期 {list(expected_labels)}",
        )
    return choose_scope_in_menu(ui, menu, label, timeout, f"{description}：选择「{label}」")


def set_input_text(ui: smoke.RelayWindow, text: str) -> None:
    ui.set_text(101, text)
    smoke.wait_until(lambda: smoke.read_control_text(ui.control(101)) == text, 4, "输入框接受文本")


def get_edit_selection(edit: smoke.HWND) -> tuple[int, int]:
    packed = smoke.smto(edit, EM_GETSEL, 0, 0, 3000) & 0xFFFFFFFF
    return packed & 0xFFFF, (packed >> 16) & 0xFFFF


def set_edit_selection(edit: smoke.HWND, start: int, end: int) -> None:
    smoke.smto(edit, EM_SETSEL, start, end, 3000)
    smoke.wait_until(lambda: get_edit_selection(edit) == (start, end), 3, "输入框选区生效")


def utf16_range(text: str, needle: str) -> tuple[int, int]:
    index = text.find(needle)
    smoke.check(index >= 0, f"草稿中找不到选区文字：{needle}")
    prefix = text[:index].encode("utf-16-le")
    selected = needle.encode("utf-16-le")
    start = len(prefix) // 2
    return start, start + len(selected) // 2


def focused_control(ui: smoke.RelayWindow) -> int:
    thread_id = user32.GetWindowThreadProcessId(ui.hwnd, None)
    smoke.check(thread_id != 0, "无法取得 Relay GUI 线程")
    info = _GUITHREADINFO()
    info.cbSize = ctypes.sizeof(_GUITHREADINFO)
    smoke.check(bool(user32.GetGUIThreadInfo(thread_id, ctypes.byref(info))), "GetGUIThreadInfo 失败")
    return smoke.handle_value(info.hwndFocus)


def wait_input_focus(ui: smoke.RelayWindow, timeout: float, description: str) -> None:
    edit = ui.control(101)
    expected = smoke.handle_value(edit)
    smoke.wait_until(lambda: focused_control(ui) == expected, timeout, description, 0.04)


def wait_input_state(
    ui: smoke.RelayWindow,
    text_value: str,
    selection: tuple[int, int],
    timeout: float,
    description: str,
) -> None:
    edit = ui.control(101)
    smoke.wait_until(
        lambda: smoke.read_control_text(edit) == text_value
        and get_edit_selection(edit) == selection,
        timeout,
        description,
        0.04,
    )


def view_hit_signature(hits: list[Hit]) -> list[str]:
    return [hit.text for hit in hits if hit.variant in ("External", "Quote")]


def item_hit_top(hits: list[Hit], item_id: str) -> int:
    fragment = f'item: "{item_id}"'
    id_fragment = f'id: "{item_id}"'
    matches = [
        hit.rect[1]
        for hit in hits
        if (hit.variant == "External" and fragment in hit.text)
        or (hit.variant == "Quote" and id_fragment in hit.text)
    ]
    smoke.check(matches, f"更新后找不到条目 {item_id} 的可访问性命中")
    return min(matches)


def wait_updated_hits(ui: smoke.RelayWindow, timeout: float) -> list[Hit]:
    def ready() -> list[Hit] | None:
        hits = accessible_hits(ui)
        texts = [hit.text for hit in hits]
        if BUILD_QUOTE not in texts:
            return None
        if len([hit for hit in hits if "host:" in hit.text]) != 1:
            return None
        if not any(VOICE_PROPOSAL in text for text in texts):
            return None
        if not any(hit.variant == "PickScope" for hit in hits):
            return None
        if not any(hit.variant == "ClearQuote" for hit in hits):
            return None
        required = (
            'id: "camera"',
            'id: "observe"',
            'id: "release"',
            'id: "missing-legacy"',
            'id: "assist"',
            'Scope("BLTINC")',
            'Scope("Relay")',
        )
        if not all(any(fragment in text for text in texts) for fragment in required):
            return None
        input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
        camera_top = item_hit_top(hits, "camera")
        build_top = item_hit_top(hits, "build")
        focus_top = item_hit_top(hits, "focus")
        if not (camera_top < build_top < focus_top):
            return None
        if not input_rect[1] < camera_top:
            return None
        return hits

    return smoke.wait_until(ready, timeout, "更新后的通栏紧凑重排与输入置顶", 0.08)


def wait_restored_hits(ui: smoke.RelayWindow, tokens: UiTokens, timeout: float) -> list[Hit]:
    def ready() -> list[Hit] | None:
        hits = accessible_hits(ui)
        texts = [hit.text for hit in hits]
        if not any(tokens.restore_title in text for text in texts):
            return None
        if not any(
            hit.variant == "Quote" and 'id: "reopen-build"' in hit.text
            for hit in hits
        ):
            return None
        if len([hit for hit in hits if "host:" in hit.text]) != 1:
            return None
        if not any(VOICE_PROPOSAL in text for text in texts):
            return None
        if not any('Scope("BLTINC")' in text for text in texts):
            return None
        if not any('Scope("Relay")' in text for text in texts):
            return None
        return hits

    return smoke.wait_until(ready, timeout, "恢复后的最新有效工作台帧", 0.08)


def assert_hit_text_hygiene(hits: list[Hit]) -> None:
    for hit in hits:
        for word in FORBIDDEN_VISIBLE_WORDS:
            smoke.check(word not in hit.text, f"界面出现禁用字眼「{word}」：{hit.text}")


def crop_raw(
    raw: bytes,
    width: int,
    height: int,
    rect: tuple[int, int, int, int],
) -> bytes:
    left = max(0, min(width, rect[0]))
    top = max(0, min(height, rect[1]))
    right = max(0, min(width, rect[2]))
    bottom = max(0, min(height, rect[3]))
    smoke.check(right > left and bottom > top, f"截图裁剪区域无效：{rect} / {width}x{height}")
    stride = width * 4
    rows: list[bytes] = []
    for y in range(top, bottom):
        start = y * stride + left * 4
        end = y * stride + right * 4
        rows.append(raw[start:end])
    return b"".join(rows)


def notice_band_rect(width: int, height: int, dpi: int) -> tuple[int, int, int, int]:
    pad = min(scaled(27, dpi), max(width // 10, 1))
    top = scaled(62, dpi) + scaled(8, dpi)
    bottom = top + scaled(12, dpi) + scaled(20, dpi)
    return pad, top, width - pad, min(bottom, height)


def wait_notice_frame_change(
    ui: smoke.RelayWindow,
    band: tuple[int, int, int, int],
    previous: bytes,
    timeout: float,
    description: str,
) -> tuple[int, int, bytes, bytes]:
    def ready() -> tuple[int, int, bytes, bytes] | None:
        width, height, raw = capture_raw(ui.hwnd)
        crop = crop_raw(raw, width, height, band)
        if crop == previous:
            return None
        return width, height, raw, crop

    return smoke.wait_until(ready, timeout, description, 0.05)


def wait_unavailable_status(
    ui: smoke.RelayWindow,
    target_words: tuple[str, ...],
    timeout: float,
    description: str,
) -> str:
    def ready() -> str | None:
        status = ui.text(110)
        if "原会话不可用" not in status:
            return None
        if not any(word in status for word in target_words):
            return None
        if any(marker in status for marker in ("已打开", "已启动", "打开成功")):
            return None
        return status

    return smoke.wait_until(ready, timeout, description, 0.04)


def average_luma(raw: bytes) -> float:
    total = 0
    samples = 0
    for offset in range(0, len(raw) - 3, 64):
        blue = raw[offset]
        green = raw[offset + 1]
        red = raw[offset + 2]
        total += 299 * red + 587 * green + 114 * blue
        samples += 1000
    smoke.check(samples > 0, "截图像素为空，无法比较明暗")
    return total / samples


def capture_painted_raw(
    ui: smoke.RelayWindow,
    timeout: float,
    description: str,
) -> tuple[int, int, bytes, int]:
    def ready() -> tuple[int, int, bytes, int] | None:
        width, height, raw = capture_raw(ui.hwnd)
        unique = _sample_unique_colors(raw)
        if unique < 4:
            return None
        return width, height, raw, unique

    return smoke.wait_until(ready, timeout, description, 0.12)


def capture_evidence(
    ui: smoke.RelayWindow,
    path: Path,
    description: str,
    timeout: float = 8.0,
) -> bytes:
    width, height, raw, unique = capture_painted_raw(
        ui,
        timeout,
        f"{description} 非空画面捕获",
    )
    save_png(path, width, height, raw)
    png = path.read_bytes()
    smoke.check(
        png.startswith(b"\x89PNG\r\n\x1a\n")
        and struct.unpack(">II", png[16:24]) == (width, height),
        f"{path.name} 写出校验失败",
    )
    smoke.log(f"已保存{description}：{path}（{width}x{height}，颜色样本 {unique}）")
    return raw


def run_ui_test(args: argparse.Namespace) -> int:
    exe_source = Path(args.exe).expanduser().resolve()
    smoke.check(exe_source.is_file(), f"找不到待测试 exe：{exe_source}")
    repository = Path(__file__).resolve().parent.parent
    models_text = (repository / "models.md").read_text(encoding="utf-8")
    run_id = uuid.uuid4().hex
    tokens = UiTokens.create()
    run_root = smoke.create_temp_root(run_id)
    server = UiLocalPiServer(tokens)
    tracker = smoke.ProcessTracker()
    apps: list[tuple[Any, smoke.RelayWindow | None]] = []
    last_ui: smoke.RelayWindow | None = None
    succeeded = False
    deadline = time.monotonic() + args.timeout

    def budget(seconds: float) -> float:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise smoke.SmokeError("UI 烟雾测试总超时")
        return min(seconds, remaining)

    try:
        copy_dir = run_root / "复制 到 中文 空格 目录"
        copy_dir.mkdir(parents=True, exist_ok=True)
        exe_copy = copy_dir / f"Relay UI 验收 {tokens.nonce}.exe"
        shutil.copy2(exe_source, exe_copy)
        unrelated_cwd = run_root / "无关 启始 目录"
        unrelated_cwd.mkdir(parents=True, exist_ok=True)
        relay_root = run_root / "Relay UI 数据"
        agent_dir = run_root / "Pi 隔离 配置"
        child_temp = run_root / "子 临时"
        workspace = relay_root / "workspace"
        workspace.mkdir(parents=True, exist_ok=True)
        smoke.write_models_config(agent_dir, server.base_url)
        base_env = smoke.sanitized_environment()
        base_env.pop("RELAY_THEME", None)
        env = smoke.build_test_environment(base_env, relay_root, agent_dir, child_temp)
        env["RELAY_THEME"] = "light"
        env["PI_OFFLINE"] = "1"
        node, cli, version = smoke.locate_pi(env)
        smoke.check(node.exists() and cli.exists(), "Pi 或 Node 不可用")

        smoke.log(f"UI 隔离测试：exe={exe_copy}，Pi {version}，本地端 {server.base_url}")
        proc = smoke.launch_relay(exe_copy, unrelated_cwd, env)
        apps.append((proc, None))
        ui = smoke.attach_relay_window(proc.pid, budget(20))
        apps[-1] = (proc, ui)
        last_ui = ui
        smoke.wait_ready(ui, budget(25), "首次启动就绪")

        pi_entries = smoke.wait_until(
            lambda: tracker.pi_children(proc.pid),
            budget(10),
            "定位 Relay 启动的真实 Pi 子进程",
        )
        smoke.assert_pi_launch(pi_entries[0][2], relay_root, repository, models_text)
        dpi = int(user32.GetDpiForWindow(ui.hwnd)) or 96
        smoke.log(f"实际系统 DPI={dpi}，主窗口 HWND={smoke.handle_value(ui.hwnd)}")
        resized_width, resized_height = resize_client(
            ui,
            WIDE_LOGICAL_WIDTH,
            WIDE_LOGICAL_HEIGHT,
            dpi,
            budget(10),
            "调整宽窗客户区到至少 1100x820 逻辑像素",
        )
        smoke.log(
            f"宽窗客户区：{resized_width}x{resized_height} 物理像素"
            f"（{resized_width * 96 / dpi:.1f}x{resized_height * 96 / dpi:.1f} 逻辑像素）"
        )

        smoke.submit_text(ui, tokens.initial_prompt)
        server.wait_dispatched(1, budget(12), "首个本地模型请求")
        server.wait_dispatched(2, budget(20), "工具结果后的第二次模型请求")
        smoke.check(
            server.events["second_blocked"].wait(budget(10)),
            "第二次模型调用未进入线程阻挡状态",
        )
        smoke.check(
            len(server.requests) >= 2 and not server.requests[1].finished,
            "第二次模型调用已在初始宽窗截图前结束",
        )
        smoke.log("通过：真实工具调用已返回，第二次模型调用被线程事件阻挡")

        hits = wait_initial_hits(ui, budget(15))
        assert_initial_hits(hits, ui)
        log_hits(hits)
        smoke.check(server.count() == 2, f"初始呈现产生异常模型请求数：{server.count()}")
        smoke.check(not server.errors, "本地模拟端错误：" + "\n".join(server.errors))

        width, height, raw, unique = capture_painted_raw(
            ui,
            budget(6),
            "初始宽窗非空画面捕获",
        )
        smoke.check(
            width >= scaled(WIDE_LOGICAL_WIDTH, dpi) and height >= scaled(WIDE_LOGICAL_HEIGHT, dpi),
            f"wide.png 未达到 1100x820 逻辑像素：实际 {width}x{height}，DPI={dpi}",
        )
        wide_input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
        for hit in hits:
            if hit.variant in ("Scope", "Quote", "External"):
                smoke.check(
                    hit.rect[0] >= 0
                    and hit.rect[1] >= 0
                    and hit.rect[2] <= width
                    and hit.rect[3] <= height,
                    f"wide.png 的在做/待办命中超出客户区：{hit.text} {hit.rect} / {width}x{height}",
                )
                smoke.check(
                    hit.rect[3] <= wide_input_rect[1],
                    f"wide.png 的在做/待办命中与输入区域重叠：{hit.text} {hit.rect} / input={wide_input_rect}",
                )
        evidence_dir = repository / "target" / "ui-evidence"
        wide_path = evidence_dir / "wide.png"
        save_png(wide_path, width, height, raw)
        png = wide_path.read_bytes()
        smoke.check(
            png.startswith(b"\x89PNG\r\n\x1a\n")
            and struct.unpack(">II", png[16:24]) == (width, height),
            "wide.png 写出校验失败",
        )
        smoke.log(
            f"已保存初始宽窗截图：{wide_path}（{width}x{height} 物理像素，"
            f"{width * 96 / dpi:.1f}x{height * 96 / dpi:.1f} 逻辑像素，颜色样本 {unique}）"
        )

        hwnd_before = smoke.handle_value(ui.hwnd)
        input_before = smoke.handle_value(ui.control(101))
        initial_input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
        initial_camera_link = find_visible_hit(
            ui,
            hits,
            lambda hit: hit.variant == "External"
            and 'item: "camera"' in hit.text
            and 'id: "camera"' in hit.text,
            "初始相机会话",
        )
        initial_focus_link = find_visible_hit(
            ui,
            hits,
            lambda hit: hit.variant == "External"
            and 'item: "focus"' in hit.text
            and 'id: "assist"' in hit.text,
            "初始唤起焦点会话",
        )
        smoke.check(
            initial_focus_link.rect[0] > initial_camera_link.rect[0] + scaled(20, dpi),
            "初始两栏布局未把 Relay 工作放到右侧列",
        )

        requests_before_interactions = server.count()
        scope_hit = find_visible_hit(
            ui, hits, lambda hit: hit.text == 'Scope("BLTINC")', "BLTINC 工作区范围"
        )
        click_hit(ui, scope_hit)
        wait_input_state(ui, "", (0, 0), budget(5), "切到 BLTINC 后显示该项目草稿")
        wait_input_focus(ui, budget(5), "点击工作区后焦点保持在输入框")

        set_input_text(ui, tokens.scope_draft)
        scope_selection = utf16_range(tokens.scope_draft, "项目草稿")
        set_edit_selection(ui.control(101), *scope_selection)
        scope_menu_labels = switch_scope_via_picker(
            ui,
            "全局",
            budget(6),
            "切到全局范围",
            ("全局", "BLTINC", "Relay"),
        )
        smoke.log(f"通过 PickScope/LISTBOX 1900 切全局：{scope_menu_labels}")
        wait_input_state(ui, "", (0, 0), budget(5), "切到全局后显示全局草稿而非项目草稿")
        wait_input_focus(ui, budget(5), "切到全局后焦点保持在输入框")

        current_hits = accessible_hits(ui)
        project_hit = find_visible_hit(
            ui, current_hits, lambda hit: hit.text == 'Scope("BLTINC")', "BLTINC 工作区范围"
        )
        click_hit(ui, project_hit)
        wait_input_state(
            ui,
            tokens.scope_draft,
            scope_selection,
            budget(5),
            "切回 BLTINC 后恢复原项目草稿和选区",
        )
        wait_input_focus(ui, budget(5), "切回工作区后焦点保持在输入框")

        current_hits = accessible_hits(ui)
        relay_hit = find_visible_hit(
            ui, current_hits, lambda hit: hit.text == 'Scope("Relay")', "Relay 工作区范围"
        )
        click_hit(ui, relay_hit)
        wait_input_state(ui, "", (0, 0), budget(5), "切到 Relay 后使用该范围空草稿")
        wait_input_focus(ui, budget(5), "切到 Relay 后焦点保持在输入框")

        current_hits = accessible_hits(ui)
        quote_hit = find_visible_hit(
            ui, current_hits, lambda hit: hit.text == BUILD_QUOTE, "任务内建议引用"
        )
        click_hit(ui, quote_hit)
        smoke.wait_until(
            lambda: any(hit.variant == "ClearQuote" for hit in accessible_hits(ui)),
            budget(5),
            "点击任务内建议后显示移除引用入口",
        )
        wait_input_state(ui, "", (0, 0), budget(5), "选择引用后进入独立引用草稿")
        wait_input_focus(ui, budget(5), "选择任务内建议后焦点保持在输入框")

        set_input_text(ui, tokens.quote_draft)
        quote_selection = utf16_range(tokens.quote_draft, tokens.selection_needle)
        set_edit_selection(ui.control(101), *quote_selection)
        wait_input_state(
            ui,
            tokens.quote_draft,
            quote_selection,
            budget(4),
            "引用草稿与中文选区写入完成",
        )
        hit_texts = [hit.text for hit in accessible_hits(ui)]
        smoke.check(any("host:" in text for text in hit_texts), "引用草稿阶段独立建议消失")
        smoke.check(any(VOICE_PROPOSAL in text for text in hit_texts), "引用草稿阶段独立建议文字消失")
        smoke.check(server.count() == requests_before_interactions, "范围切换或引用选择误发了模型请求")
        smoke.check(
            not any(tokens.scope_draft in request.raw for request in server.requests),
            "未提交的项目草稿进入了模型请求",
        )
        smoke.log("通过：工作区切换保留各自草稿与选区，任务内建议引用不误发")

        server.release_second.set()
        updated_hits = wait_updated_hits(ui, budget(25))
        smoke.check(
            smoke.handle_value(ui.hwnd) == hwnd_before
            and smoke.handle_value(ui.control(101)) == input_before
            and bool(user32.IsWindow(input_before)),
            "模型更新重排了顶层窗口或原生输入框句柄",
        )
        wait_input_state(
            ui,
            tokens.quote_draft,
            quote_selection,
            budget(8),
            "模型更新后中文草稿和选区原样保留",
        )
        wait_input_focus(ui, budget(8), "模型更新后输入框焦点原样保留")
        updated_input_rect = control_rect_in_client(ui.hwnd, ui.control(101))
        smoke.check(
            updated_input_rect[1] < initial_input_rect[1],
            f"更新后输入区未移动到正文上方：{initial_input_rect} -> {updated_input_rect}",
        )
        smoke.check(
            item_hit_top(updated_hits, "camera")
            < item_hit_top(updated_hits, "build")
            < item_hit_top(updated_hits, "focus"),
            "更新后在做条目未按相机、日常版、焦点顺序纵向重排",
        )
        updated_texts = [hit.text for hit in updated_hits]
        smoke.check(
            any('Scope("BLTINC")' in text for text in updated_texts)
            and any('Scope("Relay")' in text for text in updated_texts),
            "更新后两个工作区不再同时可见",
        )
        smoke.check(
            len([hit for hit in updated_hits if "host:" in hit.text]) == 1
            and any(VOICE_PROPOSAL in text for text in updated_texts),
            "更新后独立主动建议缺失或重复",
        )
        smoke.check(
            len([hit for hit in updated_hits if hit.text == BUILD_QUOTE]) == 1,
            "更新后任务内建议缺失或重复",
        )
        assert_hit_text_hygiene(updated_hits)

        smoke.wait_ready(ui, budget(18), "更新重排轮次完成")
        ui.wait_for_text((107,), tokens.updated_reply, budget(15), "更新后的完整管理模型回复")
        updated_raw = capture_evidence(
            ui,
            evidence_dir / "updated.png",
            "更新重排后的宽窗截图",
        )
        smoke.check(updated_raw != raw, "updated.png 与初始 wide.png 像素完全相同")
        smoke.log("通过：更新后输入置顶、通栏紧凑重排，句柄/焦点/中文草稿/选区/引用均保持")

        updated_hits = accessible_hits(ui)
        updated_view_signature = view_hit_signature(updated_hits)
        history_before_external = ui.text(107)
        base_width, base_height = client_size(ui.hwnd)
        notice_band = notice_band_rect(base_width, base_height, dpi)
        _, _, base_frame = capture_raw(ui.hwnd)
        previous_crop = crop_raw(base_frame, base_width, base_height, notice_band)
        requests_before_external = server.count()
        notice_crops: list[bytes] = []
        notice_statuses: list[str] = []
        external_targets = [
            ("missing-legacy", ("旧版发布记录",)),
            ("camera", ("相机草稿",)),
            ("observe", ("相机采样",)),
        ]
        for target_id, target_words in external_targets:
            current_hits = accessible_hits(ui)
            external_hit = find_visible_hit(
                ui,
                current_hits,
                lambda hit, wanted=target_id: hit.variant == "External"
                and f'id: "{wanted}"' in hit.text,
                f"外部会话 {target_id}",
            )
            click_hit(ui, external_hit)
            frame_width, frame_height, frame_raw, notice_crop = wait_notice_frame_change(
                ui,
                notice_band,
                previous_crop,
                budget(6),
                f"外部入口 {target_id} 的绘制提示区域变化",
            )
            smoke.check(
                notice_crop not in notice_crops,
                f"不同外部目标的提示画面未区分：{target_id}",
            )
            smoke.check(
                _sample_unique_colors(frame_raw) >= 4,
                f"外部入口 {target_id} 截图疑似空白",
            )
            notice_path = evidence_dir / f"external-{target_id}.png"
            save_png(notice_path, frame_width, frame_height, frame_raw)
            notice_png = notice_path.read_bytes()
            smoke.check(
                notice_png.startswith(b"\x89PNG\r\n\x1a\n")
                and struct.unpack(">II", notice_png[16:24]) == (frame_width, frame_height),
                f"{notice_path.name} 写出校验失败",
            )
            notice_crops.append(notice_crop)
            previous_crop = notice_crop
            status_notice = wait_unavailable_status(
                ui,
                target_words,
                budget(5),
                f"外部入口 {target_id} 的 EDIT 110 不可用提示",
            )
            smoke.check(
                status_notice not in notice_statuses,
                f"EDIT 110 未区分外部目标 {target_id}：{status_notice!r}",
            )
            notice_statuses.append(status_notice)
            smoke.log(
                f"已保存外部入口 {target_id} 提示截图：{notice_path}"
                f"（{frame_width}x{frame_height}，提示区样本 {notice_crop[:16].hex()}）"
            )
            wait_input_state(
                ui,
                tokens.quote_draft,
                quote_selection,
                budget(5),
                f"外部入口 {target_id} 点击后草稿与选区保持",
            )
            smoke.check(
                server.count() == requests_before_external,
                f"外部入口 {target_id} 误发了模型请求",
            )
            smoke.check(ui.text(107) == history_before_external, f"外部入口 {target_id} 改写了对话历史")
            smoke.check(
                any(hit.variant == "ClearQuote" for hit in accessible_hits(ui)),
                f"外部入口 {target_id} 点击后引用丢失",
            )
        time.sleep(0.3)
        smoke.check(server.count() == requests_before_external, "外部入口点击后出现额外模型请求")
        smoke.check(len(set(notice_crops)) == 3, "三个外部入口的绘制提示画面未两两区分")
        smoke.check(len(set(notice_statuses)) == 3, "三个外部入口的 EDIT 110 提示未两两区分")
        smoke.log("已保存三张外部入口提示截图；EDIT 110 均含目标名称与「原会话不可用」")
        smoke.log("通过：两个不同目的会话及不可达入口均产生独立提示画面，草稿选区引用保持且不误发")

        current_hits = accessible_hits(ui)
        updated_view_signature = view_hit_signature(current_hits)
        send_hit = find_visible_hit(ui, current_hits, lambda hit: hit.text == "Send", "发送")
        requests_before_submit = server.count()
        click_hit(ui, send_hit)
        server.wait_dispatched(4, budget(20), "实际提交后的本地模型请求")
        smoke.wait_until(
            lambda: server.count() >= requests_before_submit + 1,
            budget(5),
            "实际提交已送达本地模型请求",
        )
        submitted = server.requests[requests_before_submit]
        context_payload = json.dumps(
            {
                "workspace": "BLTINC",
                "id": "build",
                "label": f"核对日常版更新 · {BUILD_SUGGESTION}",
            },
            ensure_ascii=False,
            separators=(",", ":"),
        )
        expected_message = (
            f"[讨论上下文，仅定位，不代表同意执行] {context_payload}\n{tokens.quote_draft}"
        )
        smoke.check(
            submitted.last_user_text == expected_message,
            f"提交请求的引用锚点或原文不符：{submitted.last_user_text!r}",
        )
        smoke.check(
            all(
                tokens.scope_draft not in earlier.raw
                and tokens.quote_draft not in earlier.raw
                and "[讨论上下文，仅定位，不代表同意执行]" not in earlier.raw
                for earlier in server.requests[:requests_before_submit]
            ),
            "未提交或已替换草稿进入了更早的模型请求",
        )
        wait_input_state(ui, "", (0, 0), budget(6), "实际提交后清空输入草稿")
        wait_input_focus(ui, budget(6), "实际提交后焦点回到输入框")
        ui.wait_for_text((107,), tokens.anchor_reply, budget(25), "提交轮次最终回复")
        smoke.wait_ready(ui, budget(18), "提交轮次完成")
        user_submits = [
            request for request in server.requests[requests_before_submit:] if request.last_role == "user"
        ]
        smoke.check(
            user_submits == [submitted],
            f"实际提交产生了重复或异常的用户模型请求：{[(request.index, request.last_role) for request in server.requests[requests_before_submit:]]}",
        )
        after_invalid_hits = accessible_hits(ui)
        assert_hit_text_hygiene(after_invalid_hits)
        smoke.check(
            view_hit_signature(after_invalid_hits) == updated_view_signature,
            "无效的 relay_present 更新覆盖了最后有效帧",
        )
        smoke.check(
            not any("不应出现" in hit.text for hit in after_invalid_hits),
            "无效更新内容出现在工作台中",
        )
        smoke.log("通过：实际提交携带准确引用锚点与原文，无效更新保留最后有效帧")

        after_submit_scope_labels = switch_scope_via_picker(
            ui,
            "全局",
            budget(6),
            "提交后切回全局范围",
            ("全局", "BLTINC", "Relay"),
        )
        smoke.log(f"提交后通过 PickScope/LISTBOX 1900 切全局：{after_submit_scope_labels}")
        smoke.wait_until(
            lambda: not any(hit.variant == "ClearQuote" for hit in accessible_hits(ui)),
            budget(5),
            "切回全局后清除旧引用",
        )
        wait_input_state(ui, "", (0, 0), budget(5), "恢复前输入处于干净全局草稿")
        wait_input_focus(ui, budget(5), "恢复前焦点保持在输入框")

        smoke.submit_text(ui, tokens.restore_prompt)
        server.wait_dispatched(6, budget(15), "恢复帧模型请求")
        wait_restored_hits(ui, tokens, budget(18))
        ui.wait_for_text((107,), tokens.restore_reply, budget(15), "恢复帧轮次回复")
        smoke.wait_ready(ui, budget(18), "恢复帧轮次完成")
        restored_hits = accessible_hits(ui)
        assert_hit_text_hygiene(restored_hits)
        restored_signature = view_hit_signature(restored_hits)
        capture_evidence(ui, evidence_dir / "restored.png", "恢复帧截图")

        smoke.submit_text(ui, tokens.invalid_prompt)
        server.wait_dispatched(8, budget(15), "恢复后的无效更新请求")
        ui.wait_for_text((107,), tokens.invalid_ack, budget(20), "恢复后普通处理回复")
        smoke.wait_ready(ui, budget(18), "恢复后的无效更新轮次完成")
        invalid_after_restore = accessible_hits(ui)
        smoke.check(
            view_hit_signature(invalid_after_restore) == restored_signature,
            "恢复后的无效更新改变了当前有效帧",
        )

        smoke.submit_text(ui, tokens.ordinary_prompt)
        server.wait_dispatched(10, budget(15), "普通对话模型请求")
        ui.wait_for_text((107,), tokens.ordinary_reply, budget(15), "普通对话回复")
        smoke.wait_ready(ui, budget(18), "普通对话轮次完成")
        after_ordinary = accessible_hits(ui)
        smoke.check(
            view_hit_signature(after_ordinary) == restored_signature,
            "普通对话改变了当前工作台呈现",
        )
        smoke.check(not server.errors, "本地模拟端错误：" + "\n".join(server.errors))

        requests_before_reopen = server.count()
        smoke.close_relay_gracefully(proc, ui, tracker, budget(15))
        last_ui = None

        proc2 = smoke.launch_relay(exe_copy, unrelated_cwd, env)
        apps.append((proc2, None))
        ui2 = smoke.attach_relay_window(proc2.pid, budget(20))
        apps[-1] = (proc2, ui2)
        last_ui = ui2
        smoke.wait_ready(ui2, budget(25), "重开恢复就绪")
        wait_restored_hits(ui2, tokens, budget(18))
        time.sleep(0.8)
        smoke.check(
            server.count() == requests_before_reopen,
            "重开自动重放历史或发起额外模型请求",
        )
        reopened_hits = accessible_hits(ui2)
        assert_hit_text_hygiene(reopened_hits)
        smoke.check(
            view_hit_signature(reopened_hits) == restored_signature,
            "重开未恢复历史最新有效帧",
        )
        reopened_raw = capture_evidence(ui2, evidence_dir / "reopened.png", "重开恢复截图")
        smoke.close_relay_gracefully(proc2, ui2, tracker, budget(15))
        last_ui = None

        dark_env = dict(env)
        dark_env["RELAY_THEME"] = "dark"
        proc3 = smoke.launch_relay(exe_copy, unrelated_cwd, dark_env)
        apps.append((proc3, None))
        ui3 = smoke.attach_relay_window(proc3.pid, budget(20))
        apps[-1] = (proc3, ui3)
        last_ui = ui3
        smoke.wait_ready(ui3, budget(25), "暗色重开就绪")
        wait_restored_hits(ui3, tokens, budget(18))
        time.sleep(0.8)
        smoke.check(
            server.count() == requests_before_reopen,
            "暗色重开产生额外模型请求",
        )
        dark_raw = capture_evidence(ui3, evidence_dir / "dark.png", "暗色主题恢复截图")
        smoke.check(
            average_luma(dark_raw) + 25.0 < average_luma(reopened_raw),
            f"RELAY_THEME=dark 未使画面变暗：light={average_luma(reopened_raw):.1f}, dark={average_luma(dark_raw):.1f}",
        )
        smoke.close_relay_gracefully(proc3, ui3, tracker, budget(15))
        last_ui = None

        succeeded = True
        smoke.log(
            "UI 核心流程通过：隔离启动、重排与引用保持、外部入口、提交锚点、无效帧、"
            "普通对话不改帧、重开恢复及明暗主题"
        )
        smoke.log(f"共捕获 {server.count()} 条本地模型请求，截图目录：{evidence_dir}")
        if args.keep_temp:
            smoke.log(f"已按 --keep-temp 保留临时目录：{run_root}")
        return 0
    finally:
        if not succeeded:
            if last_ui is not None:
                try:
                    smoke.log("界面最后快照：" + json.dumps(last_ui.snapshot(), ensure_ascii=False)[:8000])
                    log_hits(accessible_hits(last_ui))
                except Exception:
                    pass
            smoke.log("HTTP 请求摘要：" + json.dumps(server.snapshot(), ensure_ascii=False))
            if server.errors:
                smoke.log("本地模拟端错误：" + "\n".join(server.errors)[-4000:])
            smoke.log(f"临时证据保留在：{run_root}")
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
            note = smoke.recycle_owned_temp(run_root, run_id)
            if note:
                smoke.log(note)


def main() -> int:
    parser = argparse.ArgumentParser(description="Relay 界面基础烟雾测试（仅 127.0.0.1 合成 SSE）")
    parser.add_argument("exe", help="待验收的 relay.exe 路径")
    parser.add_argument("--timeout", type=float, default=180.0, help="测试总超时秒数")
    parser.add_argument("--keep-temp", action="store_true", help="结束后保留经标记的临时目录")
    args = parser.parse_args()
    return run_ui_test(args)


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        smoke.log("已中断")
        sys.exit(130)
    except smoke.SmokeError as exc:
        smoke.log(f"失败：{exc}")
        sys.exit(1)
