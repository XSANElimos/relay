from __future__ import annotations

from dataclasses import dataclass
import uuid
from pathlib import Path
import json
import sys
import threading
import traceback
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import pi_fixtures as smoke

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
