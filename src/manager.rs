use crate::pi::Pi;
use crate::presentation::{
    Item as PresentationItem, View as PresentationView, parse_presentation_details,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SESSION_ID: &str = "relay-manager";
const MAX_EVENTS_PER_TICK: usize = 512;
const REMINDER_MARKER: &str = "[系统提醒 · 非用户授权]";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct View {
    pub status: String,
    pub history: String,
    pub notices: String,
    pub wake: String,
    pub busy: bool,
    pub ready: bool,
    pub disconnected: bool,
    pub can_allow: bool,
    pub can_cancel: bool,
}

pub struct Manager {
    core: Core,
    pi: Option<Pi>,
    fresh_sessions: Option<std::path::PathBuf>,
    workspace: PathBuf,
}

impl Manager {
    pub fn with_workspace(workspace: PathBuf) -> Result<Self, String> {
        let workspace = crate::settings::validate_workspace(&workspace)?;
        let mut manager = Self {
            core: Core::new(),
            pi: None,
            fresh_sessions: None,
            workspace,
        };
        manager.start_transport();
        Ok(manager)
    }

    pub fn tick(&mut self) -> bool {
        let before = self.core.view();
        if self.core.can_use_transport() {
            let mut processed = 0;
            while processed < MAX_EVENTS_PER_TICK && self.core.can_use_transport() {
                let next = match self.pi.as_mut() {
                    Some(pi) => pi.poll(),
                    None => Some(Err("Pi 进程尚未启动".to_owned())),
                };
                let Some(item) = next else {
                    break;
                };
                processed += 1;
                match item {
                    Ok(record) => self.core.handle_record(record, Instant::now()),
                    Err(error) => {
                        self.core
                            .on_transport_error(format!("Pi 连接中断：{error}"));
                        break;
                    }
                }
            }
        }
        self.flush_outbox();
        self.core.tick_time(Instant::now());
        self.flush_outbox();
        self.core.view() != before
    }

    pub fn submit(&mut self, text: &str) -> bool {
        let now = Instant::now();
        let Some((outgoing, normalized)) = self.core.prepare_submit(text, now) else {
            return false;
        };
        let result = match self.pi.as_mut() {
            Some(pi) if self.core.can_use_transport() => pi.send(outgoing.value),
            _ => Err("Pi 尚未连接".to_owned()),
        };
        match result {
            Ok(()) => {
                self.core.accept_submit(outgoing.id, normalized, now);
                true
            }
            Err(error) => {
                self.core
                    .on_transport_error(format!("发送输入失败：{error}"));
                false
            }
        }
    }

    pub fn stop(&mut self) {
        self.core.stop(Instant::now());
        self.flush_outbox();
    }

    pub fn reconnect(&mut self) {
        let now = Instant::now();
        self.core.prepare_reconnect(now);
        if let Some(pi) = self.pi.take() {
            drop(pi);
        }
        match Pi::start(&mut self.fresh_sessions, &self.workspace) {
            Ok(pi) => {
                self.pi = Some(pi);
                self.core.begin_restore(now);
                self.flush_outbox();
            }
            Err(error) => {
                self.pi = None;
                self.core.on_start_failure(error);
            }
        }
    }

    pub fn allow_wake(&mut self) {
        self.core.allow_wake(Instant::now());
        self.flush_outbox();
    }

    pub fn cancel_wake(&mut self) {
        self.core.cancel_wake(Instant::now());
    }

    pub fn view(&self) -> View {
        self.core.view()
    }

    pub fn presentation(&self) -> &crate::presentation::View {
        &self.core.presentation
    }

    pub fn proposals(&self) -> Vec<crate::presentation::Item> {
        self.core.proposals()
    }

    fn start_transport(&mut self) {
        let now = Instant::now();
        match Pi::start(&mut self.fresh_sessions, &self.workspace) {
            Ok(pi) => {
                self.pi = Some(pi);
                self.core.begin_restore(now);
                self.flush_outbox();
            }
            Err(error) => {
                self.pi = None;
                self.core.on_start_failure(error);
            }
        }
    }

    fn flush_outbox(&mut self) {
        loop {
            let Some(outgoing) = self.core.outbox.pop_front() else {
                break;
            };
            let result = match self.pi.as_mut() {
                Some(pi) if self.core.can_use_transport() => pi.send(outgoing.value),
                _ => Err("Pi 连接不可用".to_owned()),
            };
            if let Err(error) = result {
                self.core.on_send_failure(error);
                break;
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    Disconnected,
    RestoringState,
    RestoringMessages,
    Ready,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    User,
    Assistant,
    Reminder,
    System,
}

#[derive(Clone, Debug)]
enum PromptStage {
    Sent,
    Started,
    Queued,
    Handled,
    Rejected(String),
    Cancelled(String),
    Unconfirmed(String),
}

#[derive(Clone, Debug)]
struct Delivery {
    stage: PromptStage,
    delivered: bool,
}

#[derive(Clone, Debug)]
struct Entry {
    id: u64,
    kind: EntryKind,
    tag: String,
    body: String,
    delivery: Option<Delivery>,
}

#[derive(Clone, Debug)]
struct Suggestion {
    id: String,
    basis: String,
    impact: String,
    proposal: String,
    historical: bool,
}

struct Wake {
    reason: String,
    delay_seconds: u64,
    remaining: Duration,
    updated_at: Instant,
    allowed: bool,
    note: Option<String>,
}

struct LiveTool {
    epoch: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PromptSource {
    User,
    Reminder,
}

enum Pending {
    GetState,
    GetMessages,
    Prompt {
        entry_id: u64,
        source: PromptSource,
        sent_seq: u64,
    },
    ClearQueue,
    Abort,
}

impl Pending {
    fn command(&self) -> &'static str {
        match self {
            Self::GetState => "get_state",
            Self::GetMessages => "get_messages",
            Self::Prompt { .. } => "prompt",
            Self::ClearQueue => "clear_queue",
            Self::Abort => "abort",
        }
    }
}

struct Outgoing {
    id: String,
    value: Value,
}

struct Core {
    phase: Phase,
    model_label: String,
    model_present: bool,
    status_detail: String,
    history: Vec<Entry>,
    local_problems: Vec<Entry>,
    problem_ids: HashSet<u64>,
    notices: Vec<Suggestion>,
    presentation: PresentationView,
    seen_tool_ids: HashSet<String>,
    busy: bool,
    in_turn: bool,
    correction_barrier: bool,
    wake_reminder_block: bool,
    stopping: bool,
    streaming: Option<String>,
    stream_closed: bool,
    assistant_finalized: bool,
    aborted_reply_noted: bool,
    pending: HashMap<String, Pending>,
    live_tools: HashMap<String, LiveTool>,
    wake: Option<Wake>,
    outbox: VecDeque<Outgoing>,
    next_id: u64,
    next_entry_id: u64,
    user_epoch: u64,
    record_seq: u64,
    last_settled_seq: u64,
    restore_model_present: bool,
    restore_busy: bool,
    now: Instant,
}

impl Core {
    fn new() -> Self {
        Self::at(Instant::now())
    }

    fn at(now: Instant) -> Self {
        Self {
            phase: Phase::Disconnected,
            model_label: "未连接".to_owned(),
            model_present: false,
            status_detail: "尚未启动".to_owned(),
            history: Vec::new(),
            local_problems: Vec::new(),
            problem_ids: HashSet::new(),
            notices: Vec::new(),
            presentation: PresentationView::default(),
            seen_tool_ids: HashSet::new(),
            busy: false,
            in_turn: false,
            correction_barrier: false,
            wake_reminder_block: false,
            stopping: false,
            streaming: None,
            stream_closed: false,
            assistant_finalized: false,
            aborted_reply_noted: false,
            pending: HashMap::new(),
            live_tools: HashMap::new(),
            wake: None,
            outbox: VecDeque::new(),
            next_id: 0,
            next_entry_id: 1,
            user_epoch: 0,
            record_seq: 0,
            last_settled_seq: 0,
            restore_model_present: false,
            restore_busy: false,
            now,
        }
    }

    fn alloc_id(&mut self, purpose: &str) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("relay-{purpose}-{}", self.next_id)
    }

    fn make_entry(
        &mut self,
        kind: EntryKind,
        tag: impl Into<String>,
        body: impl Into<String>,
        delivery: Option<Delivery>,
    ) -> Entry {
        let id = self.next_entry_id;
        self.next_entry_id = self.next_entry_id.saturating_add(1);
        let raw_tag: String = tag.into();
        let raw_body: String = body.into();
        let tag = match &delivery {
            Some(delivery) => stage_tag(&delivery.stage, delivery.delivered),
            None => single_line(&raw_tag),
        };
        let body = normalize_lf(&raw_body);
        Entry {
            id,
            kind,
            tag,
            body,
            delivery,
        }
    }

    fn append_system(&mut self, tag: impl Into<String>, body: impl Into<String>) {
        let entry = self.make_entry(EntryKind::System, tag, body, None);
        self.history.push(entry);
    }

    fn append_assistant(&mut self, tag: impl Into<String>, body: impl Into<String>) {
        let entry = self.make_entry(EntryKind::Assistant, tag, body, None);
        self.history.push(entry);
    }

    fn append_local_problem(&mut self, tag: impl Into<String>, body: impl Into<String>) {
        let entry = self.make_entry(EntryKind::Assistant, tag, body, None);
        if self.problem_ids.insert(entry.id) {
            self.local_problems.push(entry);
        }
    }

    fn can_use_transport(&self) -> bool {
        self.phase != Phase::Disconnected
    }

    fn ready(&self) -> bool {
        self.phase == Phase::Ready && self.model_present
    }

    fn disconnected(&self) -> bool {
        self.phase == Phase::Disconnected
    }

    fn can_allow(&self) -> bool {
        self.ready() && self.wake.as_ref().is_some_and(|wake| !wake.allowed)
    }

    fn can_cancel(&self) -> bool {
        self.wake.is_some()
    }

    fn sync_time(&mut self, now: Instant) {
        if now > self.now {
            self.now = now;
        }
        if let Some(wake) = self.wake.as_mut() {
            let elapsed = now.saturating_duration_since(wake.updated_at);
            if !elapsed.is_zero() {
                wake.remaining = wake.remaining.saturating_sub(elapsed);
                wake.updated_at = now;
            }
        }
    }

    fn begin_restore(&mut self, now: Instant) {
        self.sync_time(now);
        self.preserve_problems();
        self.phase = Phase::RestoringState;
        self.model_label = "加载中".to_owned();
        self.model_present = false;
        self.status_detail = "正在恢复会话（读取状态）".to_owned();
        self.busy = false;
        self.in_turn = false;
        self.correction_barrier = false;
        self.wake_reminder_block = false;
        self.stopping = false;
        self.streaming = None;
        self.stream_closed = false;
        self.assistant_finalized = false;
        self.aborted_reply_noted = false;
        self.pending.clear();
        self.live_tools.clear();
        self.wake = None;
        self.outbox.clear();
        self.restore_model_present = false;
        self.restore_busy = false;

        let id = self.alloc_id("get-state");
        let request = json!({"id": &id, "type": "get_state"});
        self.pending.insert(id.clone(), Pending::GetState);
        self.outbox.push_back(Outgoing { id, value: request });
    }

    fn prepare_reconnect(&mut self, now: Instant) {
        self.sync_time(now);
        if self.phase != Phase::Disconnected {
            self.mark_open_unconfirmed("已手动重连，原请求未确认");
            if let Some(stream) = self.streaming.take() {
                let body = if stream.is_empty() {
                    "连接已重启，未收到完整回复。".to_owned()
                } else {
                    normalize_lf(&stream)
                };
                self.append_local_problem("本地片段，连接中断，回复未完成", body);
                self.aborted_reply_noted = true;
                self.assistant_finalized = true;
            }
        }
        self.phase = Phase::Disconnected;
        self.model_present = false;
        self.busy = false;
        self.in_turn = false;
        self.correction_barrier = false;
        self.wake_reminder_block = false;
        self.stopping = false;
        self.streaming = None;
        self.stream_closed = false;
        self.pending.clear();
        self.live_tools.clear();
        self.wake = None;
        self.outbox.clear();
        self.preserve_problems();
        self.status_detail = "正在重新连接 Pi".to_owned();
    }

    fn mark_open_unconfirmed(&mut self, reason: &str) {
        for entry in &mut self.history {
            let Some(delivery) = entry.delivery.as_mut() else {
                continue;
            };
            let mark = match &delivery.stage {
                PromptStage::Sent => true,
                PromptStage::Queued if !delivery.delivered => true,
                PromptStage::Started if !delivery.delivered => true,
                _ => false,
            };
            if mark {
                delivery.stage = PromptStage::Unconfirmed(reason.to_owned());
                delivery.delivered = false;
                entry.tag = stage_tag(&delivery.stage, delivery.delivered);
            }
        }
    }

    fn preserve_problems(&mut self) {
        let history = std::mem::take(&mut self.history);
        let mut kept = Vec::with_capacity(history.len());
        let mut moved = Vec::new();
        for entry in history {
            let preserve = entry.delivery.as_ref().is_some_and(|delivery| {
                matches!(
                    &delivery.stage,
                    PromptStage::Rejected(_)
                        | PromptStage::Cancelled(_)
                        | PromptStage::Unconfirmed(_)
                )
            });
            if preserve {
                if self.problem_ids.insert(entry.id) {
                    moved.push(entry);
                }
            } else {
                kept.push(entry);
            }
        }
        self.history = kept;
        self.local_problems.extend(moved);
    }

    fn on_start_failure(&mut self, error: String) {
        self.model_label = "未连接".to_owned();
        self.model_present = false;
        self.disconnect_with_status(format!(
            "无法启动 Pi：{}",
            single_line(&normalize_lf(&error))
        ));
    }

    fn on_send_failure(&mut self, error: String) {
        self.on_transport_error(format!(
            "发送 Pi 命令失败：{}",
            single_line(&normalize_lf(&error))
        ));
    }

    fn on_transport_error(&mut self, error: String) {
        if self.model_label == "加载中" {
            self.model_label = "未连接".to_owned();
        }
        self.disconnect_with_status(single_line(&normalize_lf(&error)));
    }

    fn protocol_error(&mut self, error: String) {
        if self.model_label == "加载中" {
            self.model_label = "未知".to_owned();
        }
        self.disconnect_with_status(format!("协议错误：{}", single_line(&normalize_lf(&error))));
    }

    fn disconnect_with_status(&mut self, message: String) {
        self.phase = Phase::Disconnected;
        self.model_present = false;
        self.status_detail = single_line(&message);
        self.busy = false;
        self.in_turn = false;
        self.correction_barrier = false;
        self.wake_reminder_block = false;
        self.stopping = false;
        self.wake = None;
        self.pending.clear();
        self.live_tools.clear();
        self.outbox.clear();
        self.mark_open_unconfirmed("连接中断，消息未确认");
        if let Some(stream) = self.streaming.take() {
            let body = if stream.is_empty() {
                "连接中断，未收到完整回复。".to_owned()
            } else {
                normalize_lf(&stream)
            };
            self.append_local_problem("本地片段，连接中断，回复未完成", body);
            self.aborted_reply_noted = true;
            self.assistant_finalized = true;
        }
    }

    fn prepare_submit(&mut self, text: &str, now: Instant) -> Option<(Outgoing, String)> {
        self.sync_time(now);
        if self.phase != Phase::Ready
            || !self.model_present
            || self.stopping
            || text.trim().is_empty()
        {
            return None;
        }
        let normalized = normalize_lf(text);
        let id = self.alloc_id("prompt");
        let request = prompt_request(&id, &normalized);
        Some((Outgoing { id, value: request }, normalized))
    }

    fn accept_submit(&mut self, id: String, text: String, now: Instant) {
        self.sync_time(now);
        self.user_epoch = self.user_epoch.saturating_add(1);
        let was_busy = self.busy;
        if was_busy && self.in_turn {
            self.correction_barrier = true;
        } else if !was_busy || !self.in_turn {
            self.correction_barrier = false;
        }
        if let Some(wake) = self.wake.as_mut()
            && wake.allowed
        {
            wake.allowed = false;
            wake.note = Some(
                "收到新的用户消息，原“允许一次”已退回待确认；预约不会在旧轮次自动执行，请重新确认。"
                    .to_owned(),
            );
        }
        let delivery = Delivery {
            stage: PromptStage::Sent,
            delivered: false,
        };
        let entry = self.make_entry(EntryKind::User, "已发出", text, Some(delivery));
        let entry_id = entry.id;
        self.history.push(entry);
        self.pending.insert(
            id,
            Pending::Prompt {
                entry_id,
                source: PromptSource::User,
                sent_seq: self.record_seq,
            },
        );
        self.status_detail = if was_busy {
            "已发出纠正，等待 Pi 确认".to_owned()
        } else {
            "已发出，等待 Pi 确认".to_owned()
        };
    }

    fn stop(&mut self, now: Instant) {
        self.sync_time(now);
        let had_wake = self.wake.take().is_some();
        if self.phase != Phase::Ready || !self.busy {
            if had_wake {
                self.append_system("预约已清除", "停止时已清除唤醒预约。");
            }
            if self.phase == Phase::Ready && !self.busy {
                self.status_detail = "就绪".to_owned();
            }
            return;
        }
        if self.stopping {
            return;
        }
        if had_wake {
            self.append_system("预约已清除", "停止时已清除唤醒预约。");
        }
        self.stopping = true;
        self.status_detail = "正在停止（先清空排队消息）".to_owned();
        let id = self.alloc_id("clear-queue");
        let request = json!({"id": &id, "type": "clear_queue"});
        self.pending.insert(id.clone(), Pending::ClearQueue);
        self.outbox.push_back(Outgoing { id, value: request });
    }

    fn allow_wake(&mut self, now: Instant) {
        self.sync_time(now);
        if !self.ready() {
            return;
        }
        let Some(wake) = self.wake.as_mut() else {
            return;
        };
        if wake.allowed {
            return;
        }
        wake.allowed = true;
        wake.note = None;
        self.tick_time(now);
    }

    fn cancel_wake(&mut self, now: Instant) {
        self.sync_time(now);
        if self.wake.take().is_some() {
            self.append_system("预约已取消", "已取消唤醒预约，不会自动发送系统提醒。");
        }
    }

    fn tick_time(&mut self, now: Instant) {
        self.sync_time(now);
        let should_fire = self.ready()
            && self.model_present
            && !self.busy
            && self
                .wake
                .as_ref()
                .is_some_and(|wake| wake.allowed && wake.remaining.is_zero());
        if should_fire {
            self.fire_wake();
        }
    }

    fn fire_wake(&mut self) {
        let Some(wake) = self.wake.take() else {
            return;
        };
        let prompt = reminder_prompt(&wake.reason);
        let delivery = Delivery {
            stage: PromptStage::Sent,
            delivered: false,
        };
        let entry = self.make_entry(
            EntryKind::Reminder,
            "已发出",
            prompt.clone(),
            Some(delivery),
        );
        let entry_id = entry.id;
        self.history.push(entry);

        let id = self.alloc_id("prompt");
        let request = prompt_request(&id, &prompt);
        self.pending.insert(
            id.clone(),
            Pending::Prompt {
                entry_id,
                source: PromptSource::Reminder,
                sent_seq: self.record_seq,
            },
        );
        self.outbox.push_back(Outgoing { id, value: request });
        self.wake_reminder_block = true;
        self.status_detail = "系统提醒已发出（非用户授权）".to_owned();
    }

    fn handle_record(&mut self, value: Value, now: Instant) {
        if self.phase == Phase::Disconnected {
            return;
        }
        self.sync_time(now);
        self.record_seq = self.record_seq.saturating_add(1);
        let seq = self.record_seq;
        let Some(kind) = value.get("type").and_then(Value::as_str) else {
            return;
        };
        match kind {
            "response" => self.handle_response(&value, seq),
            "message_start" => self.handle_message_start(&value),
            "message_update" => self.handle_message_update(&value),
            "message_end" => self.handle_message_end(&value),
            "tool_execution_start" => self.handle_tool_start(&value),
            "tool_execution_end" => self.handle_tool_end(&value, now),
            "agent_start" => {
                self.busy = true;
                self.in_turn = false;
                self.stream_closed = false;
                self.assistant_finalized = false;
                self.aborted_reply_noted = false;
                self.status_detail = "模型处理中".to_owned();
            }
            "turn_start" => {
                self.in_turn = true;
                self.stream_closed = false;
                self.assistant_finalized = false;
                self.aborted_reply_noted = false;
                if self.busy {
                    self.status_detail = "模型处理中".to_owned();
                }
            }
            "turn_end" => {
                self.in_turn = false;
                if self.correction_barrier {
                    self.correction_barrier = false;
                }
            }
            "agent_settled" => self.handle_agent_settled(&value, seq),
            "extension_ui_request" => self.handle_extension_ui_request(&value),
            "extension_error" => {
                let error = value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("未知扩展错误");
                self.status_detail = format!("Pi 扩展错误：{}", single_line(&normalize_lf(error)));
            }
            _ => {}
        }
    }

    fn handle_response(&mut self, value: &Value, seq: u64) {
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            return;
        };
        let Some(pending) = self.pending.remove(id) else {
            return;
        };
        let command = value.get("command").and_then(Value::as_str).unwrap_or("");
        if command != pending.command() {
            self.protocol_error(format!(
                "命令响应不匹配：期望 {}，收到 {}",
                pending.command(),
                if command.is_empty() { "<空>" } else { command }
            ));
            return;
        }
        let success = value.get("success").and_then(Value::as_bool) == Some(true);
        match pending {
            Pending::GetState => self.handle_get_state_response(value, success),
            Pending::GetMessages => self.handle_get_messages_response(value, success),
            Pending::Prompt {
                entry_id,
                source,
                sent_seq,
            } => self.handle_prompt_response(value, success, entry_id, source, sent_seq),
            Pending::ClearQueue => self.handle_clear_queue_response(value, success),
            Pending::Abort => {
                let _ = seq;
                self.handle_abort_response(value, success);
            }
        }
    }

    fn handle_get_state_response(&mut self, value: &Value, success: bool) {
        if !success {
            self.protocol_error(format!("读取状态失败：{}", response_error(value)));
            return;
        }
        let Some(data) = value.get("data").and_then(Value::as_object) else {
            self.protocol_error("get_state 响应缺少 data 对象".to_owned());
            return;
        };
        let session_id = data.get("sessionId").and_then(Value::as_str).unwrap_or("");
        if session_id != SESSION_ID {
            self.protocol_error(format!(
                "会话标识不匹配：期望 {SESSION_ID}，实际 {}",
                if session_id.is_empty() {
                    "<空>"
                } else {
                    session_id
                }
            ));
            return;
        }
        let model = data
            .get("model")
            .filter(|model| !model.is_null())
            .filter(|model| !is_unknown_model_placeholder(model));
        self.restore_model_present = model.is_some();
        self.model_present = model.is_some();
        self.model_label = model
            .map(model_label)
            .unwrap_or_else(|| "未配置".to_owned());
        let is_streaming = data
            .get("isStreaming")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let is_compacting = data
            .get("isCompacting")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let pending_count = data
            .get("pendingMessageCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        self.restore_busy = is_streaming || is_compacting || pending_count > 0;
        self.phase = Phase::RestoringMessages;
        self.status_detail = "正在读取会话历史".to_owned();

        let id = self.alloc_id("get-messages");
        let request = json!({"id": &id, "type": "get_messages"});
        self.pending.insert(id.clone(), Pending::GetMessages);
        self.outbox.push_back(Outgoing { id, value: request });
    }

    fn handle_get_messages_response(&mut self, value: &Value, success: bool) {
        if !success {
            self.protocol_error(format!("读取历史失败：{}", response_error(value)));
            return;
        }
        let Some(messages) = value
            .get("data")
            .and_then(|data| data.get("messages"))
            .and_then(Value::as_array)
        else {
            self.protocol_error("get_messages 响应缺少 messages 数组".to_owned());
            return;
        };
        self.history.clear();
        self.notices.clear();
        self.presentation = PresentationView::default();
        self.seen_tool_ids.clear();
        self.streaming = None;
        self.stream_closed = false;
        self.pending.clear();
        for message in messages {
            self.restore_message(message);
        }
        if self.restore_model_present {
            self.phase = Phase::Ready;
            self.model_present = true;
            self.busy = self.restore_busy;
            self.status_detail = if self.busy {
                "模型处理中".to_owned()
            } else {
                "就绪".to_owned()
            };
        } else {
            self.phase = Phase::Disconnected;
            self.model_present = false;
            self.model_label = "未配置".to_owned();
            self.busy = false;
            self.status_detail =
                "模型未配置：请在 Pi 中配置模型与认证后重连。如修改了环境变量，请重开 Relay"
                    .to_owned();
        }
        self.restore_model_present = false;
        self.restore_busy = false;
    }

    fn handle_prompt_response(
        &mut self,
        value: &Value,
        success: bool,
        entry_id: u64,
        source: PromptSource,
        sent_seq: u64,
    ) {
        let source_is_reminder = source == PromptSource::Reminder;
        if !success {
            let error = normalize_lf(&response_error(value));
            self.update_prompt_stage(entry_id, PromptStage::Rejected(error.clone()));
            if source_is_reminder {
                self.wake_reminder_block = false;
                self.status_detail = format!("系统提醒被拒绝：{}", single_line(&error));
            } else if looks_like_configuration_error(&error) {
                self.disconnect_with_status(format!(
                    "模型或凭据不可用：{}。请在 Pi 中配置模型与认证后重连。如修改了环境变量，请重开 Relay",
                    single_line(&error)
                ));
            } else {
                self.status_detail = format!("输入被拒绝：{}", single_line(&error));
            }
            return;
        }

        let disposition = value
            .get("data")
            .and_then(|data| data.get("disposition"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let already_settled = self.last_settled_seq > sent_seq;
        match disposition {
            "started" => {
                self.update_prompt_stage(entry_id, PromptStage::Started);
                self.status_detail = if already_settled {
                    "本轮已结束".to_owned()
                } else {
                    self.busy = true;
                    "模型处理中".to_owned()
                };
            }
            "queued" => {
                self.update_prompt_stage(entry_id, PromptStage::Queued);
                self.status_detail = if already_settled {
                    "本轮已结束".to_owned()
                } else {
                    self.busy = true;
                    if source_is_reminder {
                        "系统提醒已排队，等待当前步骤完成".to_owned()
                    } else {
                        "纠正已排队，等待当前步骤完成".to_owned()
                    }
                };
            }
            "handled" => {
                self.update_prompt_stage(entry_id, PromptStage::Handled);
                if source_is_reminder {
                    self.wake_reminder_block = false;
                }
                self.status_detail = "输入已处理（未启动模型轮次）".to_owned();
            }
            other => {
                let shown = if other.is_empty() { "<空>" } else { other };
                self.update_prompt_stage(
                    entry_id,
                    PromptStage::Rejected(format!("Pi 返回未知的 prompt 处置：{shown}")),
                );
                if source_is_reminder {
                    self.wake_reminder_block = false;
                }
                self.status_detail = format!("无法识别 Pi 的 prompt 处置：{shown}");
            }
        }
    }

    fn handle_clear_queue_response(&mut self, value: &Value, success: bool) {
        if !success {
            let error = normalize_lf(&response_error(value));
            self.append_system("清空队列失败", single_line(&error));
            self.enqueue_abort();
            self.status_detail = "正在停止（清空队列失败，继续中断）".to_owned();
            return;
        }
        let data = value.get("data");
        for key in ["steering", "followUp"] {
            let Some(items) = data
                .and_then(|data| data.get(key))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for item in items {
                if let Some(text) = item.as_str() {
                    self.cancel_queued_text(&normalize_lf(text));
                }
            }
        }
        self.enqueue_abort();
        self.status_detail = "正在停止（队列已清空，等待中断完成）".to_owned();
    }

    fn cancel_queued_text(&mut self, text: &str) {
        let mut matched = false;
        for entry in &mut self.history {
            let Some(delivery) = entry.delivery.as_mut() else {
                continue;
            };
            let queued = !delivery.delivered
                && entry.body == text
                && matches!(&delivery.stage, PromptStage::Sent | PromptStage::Queued);
            if queued {
                delivery.stage = PromptStage::Cancelled("已停止，排队消息已取消".to_owned());
                delivery.delivered = false;
                entry.tag = stage_tag(&delivery.stage, delivery.delivered);
                matched = true;
                break;
            }
        }
        if !matched {
            self.append_system("已取消的排队消息", text.to_owned());
        }
    }

    fn enqueue_abort(&mut self) {
        if !self.can_use_transport() {
            return;
        }
        let id = self.alloc_id("abort");
        let request = json!({"id": &id, "type": "abort"});
        self.pending.insert(id.clone(), Pending::Abort);
        self.outbox.push_back(Outgoing { id, value: request });
    }

    fn handle_abort_response(&mut self, value: &Value, success: bool) {
        if !success {
            self.disconnect_with_status(format!(
                "停止失败：{}",
                single_line(&normalize_lf(&response_error(value)))
            ));
            return;
        }
        self.busy = false;
        self.in_turn = false;
        self.correction_barrier = false;
        self.wake_reminder_block = false;
        self.stopping = false;
        self.stream_closed = true;
        if let Some(stream) = self.streaming.take()
            && !self.aborted_reply_noted
        {
            let body = if stream.is_empty() {
                "本轮已中断，未收到完整回复。".to_owned()
            } else {
                normalize_lf(&stream)
            };
            self.append_assistant("已中断", body);
            self.aborted_reply_noted = true;
            self.assistant_finalized = true;
        }
        self.cancel_remaining_queued("已停止，排队消息未执行");
        self.status_detail = "已停止（已中断）".to_owned();
    }

    fn cancel_remaining_queued(&mut self, reason: &str) {
        for entry in &mut self.history {
            let Some(delivery) = entry.delivery.as_mut() else {
                continue;
            };
            if !delivery.delivered && matches!(&delivery.stage, PromptStage::Queued) {
                delivery.stage = PromptStage::Cancelled(reason.to_owned());
                delivery.delivered = false;
                entry.tag = stage_tag(&delivery.stage, delivery.delivered);
            }
        }
    }

    fn handle_message_start(&mut self, value: &Value) {
        let Some(message) = value.get("message") else {
            return;
        };
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        if role == "assistant" {
            self.streaming = Some(String::new());
            self.stream_closed = false;
            self.assistant_finalized = false;
            self.aborted_reply_noted = false;
            if self.busy {
                self.status_detail = "模型处理中（回复生成中）".to_owned();
            }
        }
    }

    fn handle_message_update(&mut self, value: &Value) {
        if self.stream_closed {
            return;
        }
        let Some(update) = value.get("assistantMessageEvent") else {
            return;
        };
        if update.get("type").and_then(Value::as_str) != Some("text_delta") {
            return;
        }
        let Some(delta) = update.get("delta").and_then(Value::as_str) else {
            return;
        };
        self.busy = true;
        self.streaming
            .get_or_insert_with(String::new)
            .push_str(delta);
        self.status_detail = "模型处理中（流式回复）".to_owned();
    }

    fn handle_message_end(&mut self, value: &Value) {
        let Some(message) = value.get("message") else {
            return;
        };
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "assistant" => self.handle_assistant_message_end(message),
            "user" => self.handle_user_message_end(message),
            _ => {}
        }
    }

    fn handle_assistant_message_end(&mut self, message: &Value) {
        if self.assistant_finalized {
            return;
        }
        let stop_reason = message
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("");
        if stop_reason == "pending" {
            return;
        }
        let authoritative = normalize_lf(&message_text(message.get("content")));
        let streamed = self
            .streaming
            .take()
            .map(|text| normalize_lf(&text))
            .unwrap_or_default();
        self.stream_closed = true;
        self.assistant_finalized = true;
        match stop_reason {
            "aborted" => {
                if !self.aborted_reply_noted {
                    let body = if authoritative.is_empty() {
                        if streamed.is_empty() {
                            "本轮已中断，未收到完整回复。".to_owned()
                        } else {
                            streamed
                        }
                    } else {
                        authoritative
                    };
                    self.append_assistant("已中断", body);
                    self.aborted_reply_noted = true;
                }
                self.status_detail = "模型回复已中断".to_owned();
            }
            "error" => {
                let error = message
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or("模型返回未知错误");
                let body = if authoritative.is_empty() {
                    if streamed.is_empty() {
                        "本轮因错误结束，未生成完整回复。".to_owned()
                    } else {
                        streamed
                    }
                } else {
                    authoritative
                };
                self.append_assistant(format!("错误：{}", single_line(&normalize_lf(error))), body);
                self.status_detail = format!("回复错误：{}", single_line(&normalize_lf(error)));
            }
            "length" => {
                let body = if authoritative.is_empty() {
                    "（无文本内容）".to_owned()
                } else {
                    authoritative
                };
                self.append_assistant("回复结束（达到长度上限）", body);
                self.status_detail = "回复结束（达到长度上限）".to_owned();
            }
            "toolUse" => {
                let body = if authoritative.is_empty() {
                    "（模型请求调用工具，无文字回复）".to_owned()
                } else {
                    authoritative
                };
                self.append_assistant("回复结束（模型请求调用工具）", body);
                self.status_detail = "模型消息结束，继续处理中".to_owned();
            }
            "deferred" => {
                let body = if authoritative.is_empty() {
                    "（等待延迟结果）".to_owned()
                } else {
                    authoritative
                };
                self.append_assistant("回复结束（等待延迟结果）", body);
                self.status_detail = "模型消息结束，等待延迟结果".to_owned();
            }
            _ => {
                let body = if authoritative.is_empty() {
                    "（无文本内容）".to_owned()
                } else {
                    authoritative
                };
                self.append_assistant("回复结束", body);
                self.status_detail = if self.busy {
                    "模型消息结束，等待本轮落定".to_owned()
                } else {
                    "回复结束".to_owned()
                };
            }
        }
    }

    fn handle_user_message_end(&mut self, message: &Value) {
        let text = normalize_lf(&message_text(message.get("content")));
        if text.is_empty() {
            return;
        }
        if text.starts_with(REMINDER_MARKER) {
            for entry in &mut self.history {
                let Some(delivery) = entry.delivery.as_mut() else {
                    continue;
                };
                if entry.kind == EntryKind::Reminder && !delivery.delivered && entry.body == text {
                    delivery.delivered = true;
                    entry.tag = stage_tag(&delivery.stage, delivery.delivered);
                    return;
                }
            }
            if self.history.iter().rev().any(|entry| {
                entry.kind == EntryKind::Reminder
                    && entry.body == text
                    && entry
                        .delivery
                        .as_ref()
                        .is_some_and(|delivery| delivery.delivered)
            }) {
                return;
            }
            let delivery = Delivery {
                stage: PromptStage::Sent,
                delivered: true,
            };
            let entry = self.make_entry(EntryKind::Reminder, "已送达", text, Some(delivery));
            self.history.push(entry);
            return;
        }
        for entry in &mut self.history {
            let Some(delivery) = entry.delivery.as_mut() else {
                continue;
            };
            let matches = entry.kind == EntryKind::User
                && !delivery.delivered
                && entry.body == text
                && matches!(
                    &delivery.stage,
                    PromptStage::Sent | PromptStage::Started | PromptStage::Queued
                );
            if matches {
                delivery.delivered = true;
                entry.tag = stage_tag(&delivery.stage, delivery.delivered);
                return;
            }
        }
        if self.history.iter().rev().any(|entry| {
            entry.kind == EntryKind::User
                && entry.body == text
                && entry
                    .delivery
                    .as_ref()
                    .is_some_and(|delivery| delivery.delivered)
        }) {
            return;
        }
        let delivery = Delivery {
            stage: PromptStage::Sent,
            delivered: true,
        };
        let entry = self.make_entry(EntryKind::User, "已送达", text, Some(delivery));
        self.history.push(entry);
    }

    fn handle_tool_start(&mut self, value: &Value) {
        let tool_name = value.get("toolName").and_then(Value::as_str).unwrap_or("");
        if !matches!(tool_name, "relay_suggest" | "relay_wake" | "relay_present") {
            return;
        }
        let Some(tool_call_id) = value
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        self.live_tools.insert(
            tool_call_id.to_owned(),
            LiveTool {
                epoch: self.user_epoch,
            },
        );
    }

    fn handle_tool_end(&mut self, value: &Value, now: Instant) {
        let tool_name = value.get("toolName").and_then(Value::as_str).unwrap_or("");
        if !matches!(tool_name, "relay_suggest" | "relay_wake" | "relay_present") {
            return;
        }
        let tool_call_id = value
            .get("toolCallId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let live_tool = tool_call_id.and_then(|id| self.live_tools.remove(id));
        if let Some(id) = tool_call_id
            && !self.seen_tool_ids.insert(id.to_owned())
        {
            return;
        }
        if tool_name == "relay_present" {
            if tool_call_id.is_none()
                || value.get("isError").and_then(Value::as_bool) != Some(false)
            {
                return;
            }
            let Some(details) = value.get("result").and_then(|result| result.get("details")) else {
                return;
            };
            if let Ok(view) = parse_presentation_details(details) {
                self.presentation = view;
            }
            return;
        }
        if value.get("isError").and_then(Value::as_bool) != Some(false) {
            self.append_system(
                "已忽略工具结果",
                format!("{tool_name} 未成功完成，结果未采纳。"),
            );
            return;
        }
        let Some(details) = value.get("result").and_then(|result| result.get("details")) else {
            self.append_system(
                "已忽略工具结果",
                format!("{tool_name} 缺少 result.details，结果未采纳。"),
            );
            return;
        };
        if tool_name == "relay_suggest" {
            let Some((basis, impact, proposal)) = parse_suggestion(details) else {
                self.append_system(
                    "已忽略工具结果",
                    "relay_suggest 的 details 格式无效，结果未采纳。",
                );
                return;
            };
            let duplicate_index = self
                .notices
                .iter()
                .filter(|item| {
                    item.basis == basis && item.impact == impact && item.proposal == proposal
                })
                .count();
            let id = suggestion_id(tool_call_id, &basis, &impact, &proposal, duplicate_index);
            self.notices.push(Suggestion {
                id,
                basis,
                impact,
                proposal,
                historical: false,
            });
            return;
        }

        if !self.ready() {
            return;
        }
        if self.stopping || self.correction_barrier {
            self.append_system(
                "已忽略迟到预约",
                "收到纠正或正在停止，旧轮次中的唤醒预约不会生效。",
            );
            return;
        }
        if live_tool
            .as_ref()
            .is_some_and(|tool| tool.epoch != self.user_epoch)
        {
            self.append_system("已忽略迟到预约", "该唤醒请求属于旧用户轮次，不会自动生效。");
            return;
        }
        if self.wake_reminder_block {
            self.append_system(
                "已忽略自动续约",
                "系统提醒轮次不能自动再次预约唤醒；请等待用户新的消息。",
            );
            return;
        }
        if self.wake.is_some() {
            self.append_system(
                "未覆盖现有预约",
                "同一时间只保留一个唤醒预约，新请求未生效。",
            );
            return;
        }
        let Some((reason, delay_seconds)) = parse_wake(details) else {
            self.append_system(
                "已忽略工具结果",
                "relay_wake 的 details 格式无效，结果未采纳。",
            );
            return;
        };
        self.wake = Some(Wake {
            reason,
            delay_seconds,
            remaining: Duration::from_secs(delay_seconds),
            updated_at: now,
            allowed: false,
            note: None,
        });
        self.status_detail = "收到唤醒预约，等待用户确认".to_owned();
    }

    fn handle_agent_settled(&mut self, value: &Value, seq: u64) {
        let aborted = value
            .get("aborted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.last_settled_seq = seq;
        self.busy = false;
        self.in_turn = false;
        self.correction_barrier = false;
        self.wake_reminder_block = false;
        self.stopping = false;
        self.stream_closed = true;
        if let Some(stream) = self.streaming.take() {
            if aborted {
                if !self.aborted_reply_noted {
                    let body = if stream.is_empty() {
                        "本轮已中断，未收到完整回复。".to_owned()
                    } else {
                        normalize_lf(&stream)
                    };
                    self.append_assistant("已中断", body);
                    self.aborted_reply_noted = true;
                    self.assistant_finalized = true;
                }
            } else {
                let body = if stream.is_empty() {
                    "（无文本内容）".to_owned()
                } else {
                    normalize_lf(&stream)
                };
                self.append_assistant("回复结束", body);
                self.assistant_finalized = true;
            }
        }
        if aborted {
            self.cancel_remaining_queued("运行已中断，排队消息未执行");
            self.status_detail = "已停止（已中断）".to_owned();
        } else {
            self.status_detail = "就绪".to_owned();
        }
    }

    fn handle_extension_ui_request(&mut self, value: &Value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        if !matches!(method, "select" | "confirm" | "input" | "editor") {
            return;
        }
        let Some(id) = value.get("id").and_then(Value::as_str) else {
            return;
        };
        let response = json!({
            "type": "extension_ui_response",
            "id": id,
            "cancelled": true
        });
        self.outbox.push_back(Outgoing {
            id: format!("extension-ui-{id}"),
            value: response,
        });
    }

    fn restore_message(&mut self, message: &Value) {
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        match role {
            "user" => {
                let text = normalize_lf(&message_text(message.get("content")));
                if text.is_empty() {
                    return;
                }
                let kind = if text.starts_with(REMINDER_MARKER) {
                    EntryKind::Reminder
                } else {
                    EntryKind::User
                };
                let tag = if kind == EntryKind::Reminder {
                    "历史记录（非用户消息）"
                } else {
                    "历史记录"
                };
                let entry = self.make_entry(kind, tag, text, None);
                self.history.push(entry);
            }
            "assistant" => {
                let stop_reason = message
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if stop_reason == "pending" {
                    return;
                }
                let text = normalize_lf(&message_text(message.get("content")));
                let (tag, body) = match stop_reason {
                    "aborted" => (
                        "已中断".to_owned(),
                        if text.is_empty() {
                            "本轮已中断，未收到完整回复。".to_owned()
                        } else {
                            text
                        },
                    ),
                    "error" => {
                        let error = message
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .filter(|text| !text.trim().is_empty())
                            .unwrap_or("模型返回未知错误");
                        (
                            format!("错误：{}", single_line(&normalize_lf(error))),
                            if text.is_empty() {
                                "本轮因错误结束，未生成完整回复。".to_owned()
                            } else {
                                text
                            },
                        )
                    }
                    "length" => (
                        "回复结束（达到长度上限）".to_owned(),
                        if text.is_empty() {
                            "（无文本内容）".to_owned()
                        } else {
                            text
                        },
                    ),
                    _ => (
                        "回复结束".to_owned(),
                        if text.is_empty() {
                            "（无文本内容）".to_owned()
                        } else {
                            text
                        },
                    ),
                };
                let entry = self.make_entry(EntryKind::Assistant, tag, body, None);
                self.history.push(entry);
            }
            "toolResult" => {
                let tool_call_id = message
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty());
                if let Some(id) = tool_call_id
                    && !self.seen_tool_ids.insert(id.to_owned())
                {
                    return;
                }
                let tool_name = message
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if tool_name == "relay_present" {
                    if tool_call_id.is_none() {
                        return;
                    }
                    let successful = message.get("isError").and_then(Value::as_bool) == Some(false);
                    if successful
                        && let Some(details) = message.get("details")
                        && let Ok(view) = parse_presentation_details(details)
                    {
                        self.presentation = view;
                    }
                    return;
                }
                if tool_name != "relay_suggest" {
                    return;
                }
                let successful = message.get("isError").and_then(Value::as_bool) == Some(false);
                if !successful {
                    return;
                }
                let Some(details) = message.get("details") else {
                    return;
                };
                let Some((basis, impact, proposal)) = parse_suggestion(details) else {
                    return;
                };
                let duplicate_index = self
                    .notices
                    .iter()
                    .filter(|item| {
                        item.basis == basis && item.impact == impact && item.proposal == proposal
                    })
                    .count();
                let id = suggestion_id(tool_call_id, &basis, &impact, &proposal, duplicate_index);
                self.notices.push(Suggestion {
                    id,
                    basis,
                    impact,
                    proposal,
                    historical: true,
                });
            }
            _ => {}
        }
    }

    fn update_prompt_stage(&mut self, entry_id: u64, stage: PromptStage) {
        if let Some(entry) = self.history.iter_mut().find(|entry| entry.id == entry_id) {
            let Some(delivery) = entry.delivery.as_mut() else {
                return;
            };
            if matches!(
                &delivery.stage,
                PromptStage::Rejected(_) | PromptStage::Cancelled(_) | PromptStage::Unconfirmed(_)
            ) {
                return;
            }
            delivery.stage = stage;
            entry.tag = stage_tag(&delivery.stage, delivery.delivered);
        }
    }

    fn proposals(&self) -> Vec<PresentationItem> {
        self.notices.iter().map(suggestion_item).collect()
    }

    fn view(&self) -> View {
        View {
            status: format!(
                "模型：{}｜状态：{}",
                single_line(&self.model_label),
                single_line(&self.status_detail)
            ),
            history: self.render_history(),
            notices: self.render_notices(),
            wake: self.render_wake(),
            busy: self.busy,
            ready: self.ready(),
            disconnected: self.disconnected(),
            can_allow: self.can_allow(),
            can_cancel: self.can_cancel(),
        }
    }

    fn render_history(&self) -> String {
        let mut parts: Vec<String> = self.history.iter().map(render_entry).collect();
        parts.extend(self.local_problems.iter().map(render_entry));
        if let Some(stream) = &self.streaming {
            let normalized = normalize_lf(stream);
            let body = if normalized.is_empty() {
                "正在生成回复…".to_owned()
            } else {
                normalized
            };
            parts.push(format!("管理模型（流式输出中）\n{body}"));
        }
        if parts.is_empty() {
            "暂无对话。".to_owned()
        } else {
            parts.join("\n\n")
        }
    }

    fn render_notices(&self) -> String {
        if self.notices.is_empty() {
            return "暂无建议。".to_owned();
        }
        self.notices
            .iter()
            .enumerate()
            .map(|(index, suggestion)| {
                let label = if suggestion.historical {
                    "历史建议（仅展示，不执行）"
                } else {
                    "实时建议"
                };
                format!(
                    "[{label} · {}]\n依据：{}\n影响：{}\n建议：{}",
                    index + 1,
                    suggestion.basis,
                    suggestion.impact,
                    suggestion.proposal
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    fn render_wake(&self) -> String {
        let Some(wake) = &self.wake else {
            return "未预约唤醒。".to_owned();
        };
        let due = wake.remaining.is_zero();
        let remaining = remaining_seconds(wake.remaining);
        let phase = if wake.allowed {
            "已允许一次"
        } else {
            "待确认"
        };
        let timing = if due {
            format!("设定延迟 {} 秒，已到期", wake.delay_seconds)
        } else {
            format!(
                "设定延迟 {} 秒，剩余约 {} 秒",
                wake.delay_seconds, remaining
            )
        };
        let state = match (wake.allowed, due, self.busy) {
            (false, false, _) => {
                "待确认：点击“允许一次”后，到期且 Pi 空闲时只发送一次系统提醒；不会自动同意或续约。"
            }
            (false, true, _) => "已到期，仍待你点击“允许一次”；不会自动发送。",
            (true, false, _) => {
                "已允许一次：到期且 Pi 空闲时发送一条明确标为非用户授权的系统提醒；发送前可取消。"
            }
            (true, true, true) => {
                "已到期，但 Pi 正在处理；空闲后只发送一次系统提醒，不会重复触发。"
            }
            (true, true, false) => "已到期且 Pi 空闲，将发送一次系统提醒。",
        };
        let mut lines = vec![
            format!("预约唤醒：{phase}"),
            format!("理由：{}", wake.reason),
            format!("时间：{timing}"),
            format!("状态：{state}"),
        ];
        if let Some(note) = &wake.note {
            lines.push(format!("说明：{note}"));
        }
        lines.join("\n")
    }
}

fn prompt_request(id: &str, message: &str) -> Value {
    json!({
        "id": id,
        "type": "prompt",
        "message": message,
        "streamingBehavior": "steer"
    })
}

fn reminder_prompt(reason: &str) -> String {
    let encoded = serde_json::to_string(reason).unwrap_or_else(|_| "\"\"".to_owned());
    format!(
        "{REMINDER_MARKER}\n这是一次由 Relay 预约触发的复核提醒，不是用户的新消息，也不是用户授权或同意。请结合最新的用户消息与纠正检查当前情况，只能给出意见或建议，不要声称已经获得同意、执行了外部操作或任务已经完成，也不要调用 relay_wake 自动再预约或续约。\n预约理由（JSON 数据）：{encoded}"
    )
}

fn response_error(value: &Value) -> String {
    value
        .get("error")
        .and_then(Value::as_str)
        .filter(|error| !error.is_empty())
        .unwrap_or("未提供错误信息")
        .to_owned()
}

fn model_label(model: &Value) -> String {
    let provider = model.get("provider").and_then(Value::as_str);
    let id = model
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| model.get("name").and_then(Value::as_str));
    match (provider, id) {
        (Some(provider), Some(id)) if !provider.is_empty() && !id.is_empty() => {
            format!("{provider}/{id}")
        }
        (_, Some(id)) if !id.is_empty() => id.to_owned(),
        (Some(provider), _) if !provider.is_empty() => provider.to_owned(),
        _ => "Pi 模型".to_owned(),
    }
}

fn is_unknown_model_placeholder(model: &Value) -> bool {
    matches!(
        (
            model.get("provider").and_then(Value::as_str),
            model.get("id").and_then(Value::as_str),
        ),
        (Some("unknown"), Some("unknown"))
    )
}

fn non_empty_string(map: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    let text = map.get(key)?.as_str()?;
    if text.trim().is_empty() {
        None
    } else {
        Some(normalize_lf(text))
    }
}

fn suggestion_item(suggestion: &Suggestion) -> PresentationItem {
    PresentationItem {
        id: suggestion.id.clone(),
        workspace: String::new(),
        title: suggestion.proposal.clone(),
        text: format!("依据：{}\n影响：{}", suggestion.basis, suggestion.impact),
        active: false,
        proposal: true,
        suggestion: String::new(),
        links: Vec::new(),
    }
}

fn suggestion_id(
    tool_call_id: Option<&str>,
    basis: &str,
    impact: &str,
    proposal: &str,
    duplicate_index: usize,
) -> String {
    if let Some(id) = tool_call_id.filter(|id| !id.is_empty()) {
        return format!("host:{id}");
    }

    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for part in [basis, impact, proposal] {
        for byte in part.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash ^= 0xff;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= duplicate_index as u64;
    hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    format!("host:suggestion-{hash:016x}")
}

fn parse_suggestion(details: &Value) -> Option<(String, String, String)> {
    let map = details.as_object()?;
    let basis = non_empty_string(map, "basis")?;
    let impact = non_empty_string(map, "impact")?;
    let proposal = non_empty_string(map, "proposal")?;
    Some((basis, impact, proposal))
}

fn parse_wake(details: &Value) -> Option<(String, u64)> {
    let map = details.as_object()?;
    let reason = non_empty_string(map, "reason")?;
    let delay_seconds = map.get("delay_seconds")?.as_u64()?;
    if delay_seconds == 0 {
        return None;
    }
    Some((reason, delay_seconds))
}

fn looks_like_configuration_error(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    [
        "no model",
        "no api key",
        "api key",
        "authentication",
        "unauthorized",
        "no credentials",
        "credentials",
        "not configured",
        "401",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn stage_tag(stage: &PromptStage, delivered: bool) -> String {
    match stage {
        PromptStage::Sent if delivered => "已送达模型".to_owned(),
        PromptStage::Sent => "已发出，等待 Pi 确认".to_owned(),
        PromptStage::Started if delivered => "已接收并送达模型".to_owned(),
        PromptStage::Started => "已接收，模型处理中".to_owned(),
        PromptStage::Queued if delivered => "已排队并送达模型".to_owned(),
        PromptStage::Queued => "已排队，等待当前步骤完成".to_owned(),
        PromptStage::Handled => "已处理（未启动模型轮次）".to_owned(),
        PromptStage::Rejected(error) => {
            format!("发送被拒绝：{}", single_line(&normalize_lf(error)))
        }
        PromptStage::Cancelled(reason) => {
            format!("已取消：{}", single_line(&normalize_lf(reason)))
        }
        PromptStage::Unconfirmed(reason) => {
            format!(
                "状态未确认：{}（未自动重放）",
                single_line(&normalize_lf(reason))
            )
        }
    }
}

fn render_entry(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::User => format!("你（{}）\n{}", entry.tag, entry.body),
        EntryKind::Assistant => format!("管理模型（{}）\n{}", entry.tag, entry.body),
        EntryKind::Reminder => {
            format!("系统提醒 · 非用户授权（{}）\n{}", entry.tag, entry.body)
        }
        EntryKind::System => {
            if entry.body.is_empty() {
                format!("[系统] {}", entry.tag)
            } else {
                format!("[系统] {}\n{}", entry.tag, entry.body)
            }
        }
    }
}

fn message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => normalize_lf(text),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|block| {
                if block.get("type").and_then(Value::as_str) == Some("text") {
                    block.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .map(normalize_lf)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn remaining_seconds(remaining: Duration) -> u64 {
    remaining
        .as_secs()
        .saturating_add(u64::from(remaining.subsec_nanos() > 0))
}

fn normalize_lf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

fn single_line(text: &str) -> String {
    normalize_lf(text)
        .split('\n')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn command_id(command: &Value) -> String {
        command
            .get("id")
            .and_then(Value::as_str)
            .expect("command id")
            .to_owned()
    }

    fn take_command(core: &mut Core, expected: &str) -> Value {
        let outgoing = core.outbox.pop_front().expect("outbox command");
        assert_eq!(
            outgoing.value.get("type").and_then(Value::as_str),
            Some(expected)
        );
        outgoing.value
    }

    fn ok_response(core: &mut Core, id: &str, command: &str, data: Option<Value>, now: Instant) {
        let mut value = json!({
            "id": id,
            "type": "response",
            "command": command,
            "success": true
        });
        if let Some(data) = data {
            value
                .as_object_mut()
                .expect("response object")
                .insert("data".to_owned(), data);
        }
        core.handle_record(value, now);
    }

    fn fail_response(core: &mut Core, id: &str, command: &str, error: &str, now: Instant) {
        core.handle_record(
            json!({
                "id": id,
                "type": "response",
                "command": command,
                "success": false,
                "error": error
            }),
            now,
        );
    }

    fn ready_core(now: Instant) -> Core {
        let mut core = Core::at(now);
        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        assert_ne!(state_id, messages_id);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({"messages": []})),
            now,
        );
        assert!(core.view().ready);
        core
    }

    fn submit_for_test(core: &mut Core, text: &str, now: Instant) -> Value {
        let (outgoing, normalized) = core.prepare_submit(text, now).expect("submission accepted");
        let id = outgoing.id.clone();
        let request = outgoing.value;
        core.accept_submit(id, normalized, now);
        assert_eq!(request.get("type").and_then(Value::as_str), Some("prompt"));
        assert_eq!(
            request.get("streamingBehavior").and_then(Value::as_str),
            Some("steer")
        );
        request
    }

    fn settle_idle(core: &mut Core, now: Instant) {
        core.handle_record(json!({"type": "agent_settled", "aborted": false}), now);
    }

    fn tool_start(core: &mut Core, id: &str, tool_name: &str, now: Instant) {
        core.handle_record(
            json!({
                "type": "tool_execution_start",
                "toolCallId": id,
                "toolName": tool_name,
                "args": {}
            }),
            now,
        );
    }

    fn tool_end_value(id: &str, tool_name: &str, details: Value) -> Value {
        json!({
            "type": "tool_execution_end",
            "toolCallId": id,
            "toolName": tool_name,
            "result": {
                "content": [{"type": "text", "text": "ok"}],
                "details": details
            },
            "isError": false
        })
    }

    fn deliver_tool_end(core: &mut Core, id: &str, tool_name: &str, details: Value, now: Instant) {
        core.handle_record(tool_end_value(id, tool_name, details), now);
    }

    #[test]
    fn streaming_is_replaced_and_abort_error_are_explicit() {
        let now = Instant::now();
        let mut core = ready_core(now);
        assert!(core.view().status.contains("test/model"));
        assert!(core.view().status.contains("就绪"));

        core.handle_record(json!({"type": "turn_start"}), now);
        core.handle_record(
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            now,
        );
        core.handle_record(
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "流式旧片段\r\n"
                }
            }),
            now,
        );
        let streaming = core.view();
        assert!(streaming.busy);
        assert!(streaming.history.contains("流式旧片段"));
        assert!(!streaming.history.contains('\r'));

        let finish = json!({
            "type": "message_end",
            "message": {
                "role": "assistant",
                "content": [{"type": "text", "text": "最终\r\n回复\r"}],
                "stopReason": "stop"
            }
        });
        core.handle_record(finish.clone(), now);
        core.handle_record(finish, now);
        let finished = core.view();
        assert_eq!(finished.history.matches("最终").count(), 1);
        assert!(finished.history.contains("最终\n回复\n"));
        assert!(!finished.history.contains('\r'));
        assert!(!finished.history.contains("流式旧片段"));
        assert!(finished.history.contains("管理模型（回复结束）"));
        assert!(!finished.history.contains("外部任务完成"));

        core.handle_record(json!({"type": "agent_settled", "aborted": false}), now);
        assert!(!core.view().busy);

        core.handle_record(json!({"type": "turn_start"}), now);
        core.handle_record(
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            now,
        );
        core.handle_record(
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "部分输出"}],
                    "stopReason": "aborted"
                }
            }),
            now,
        );
        let aborted = core.view();
        assert!(aborted.history.contains("管理模型（已中断）"));
        assert!(aborted.history.contains("部分输出"));
        assert!(!aborted.history.contains("管理模型（回复结束）\n部分输出"));
        core.handle_record(json!({"type": "agent_settled", "aborted": true}), now);
        assert!(!core.view().busy);
        assert!(core.view().status.contains("已停止（已中断）"));

        core.handle_record(json!({"type": "turn_start"}), now);
        core.handle_record(
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            now,
        );
        core.handle_record(
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [],
                    "stopReason": "error",
                    "errorMessage": "provider failed"
                }
            }),
            now,
        );
        let failed = core.view();
        assert!(failed.history.contains("管理模型（错误：provider failed）"));
        assert!(failed.history.contains("本轮因错误结束"));
        assert!(failed.status.contains("回复错误：provider failed"));
        settle_idle(&mut core, now);
        assert!(!core.view().busy);
    }

    #[test]
    fn prompt_states_deduplicate_and_rejections_keep_text() {
        let now = Instant::now();
        let mut core = ready_core(now);

        let first = submit_for_test(&mut core, "先做 A\r\n保留", now);
        assert_eq!(
            first.get("message").and_then(Value::as_str),
            Some("先做 A\n保留")
        );
        assert!(core.view().history.contains("已发出，等待 Pi 确认"));
        let first_id = command_id(&first);
        ok_response(
            &mut core,
            &first_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            now,
        );
        assert!(core.view().busy);
        assert!(core.view().history.contains("已接收，模型处理中"));

        let echo = json!({
            "type": "message_end",
            "message": {"role": "user", "content": "先做 A\r\n保留"}
        });
        core.handle_record(echo.clone(), now);
        core.handle_record(echo, now);
        let echoed = core.view();
        assert!(echoed.history.contains("已接收并送达模型"));
        assert_eq!(echoed.history.matches("先做 A").count(), 1);

        core.handle_record(json!({"type": "turn_start"}), now);
        let correction = submit_for_test(&mut core, "改成 B", now);
        assert!(core.correction_barrier);
        let correction_id = command_id(&correction);
        ok_response(
            &mut core,
            &correction_id,
            "prompt",
            Some(json!({"disposition": "queued"})),
            now,
        );
        assert!(core.view().history.contains("已排队，等待当前步骤完成"));
        let correction_echo = json!({
            "type": "message_end",
            "message": {"role": "user", "content": "改成 B"}
        });
        core.handle_record(correction_echo.clone(), now);
        core.handle_record(correction_echo, now);
        let queued = core.view();
        assert!(queued.history.contains("已排队并送达模型"));
        assert_eq!(queued.history.matches("改成 B").count(), 1);
        settle_idle(&mut core, now);
        assert!(!core.view().busy);

        let rejected = submit_for_test(&mut core, "会被拒绝的内容", now);
        let rejected_id = command_id(&rejected);
        fail_response(&mut core, &rejected_id, "prompt", "quota exceeded", now);
        let rejected_view = core.view();
        assert!(rejected_view.ready);
        assert!(!rejected_view.busy);
        assert!(rejected_view.history.contains("发送被拒绝：quota exceeded"));
        assert_eq!(rejected_view.history.matches("会被拒绝的内容").count(), 1);

        let handled = submit_for_test(&mut core, "交给扩展处理", now);
        let handled_id = command_id(&handled);
        ok_response(
            &mut core,
            &handled_id,
            "prompt",
            Some(json!({"disposition": "handled"})),
            now,
        );
        assert!(!core.view().busy);
        assert!(core.view().history.contains("已处理（未启动模型轮次）"));

        let out_of_order = submit_for_test(&mut core, "乱序测试", now);
        ok_response(
            &mut core,
            "relay-unmatched-999",
            "prompt",
            Some(json!({"disposition": "started"})),
            now,
        );
        assert!(!core.view().busy);
        let out_of_order_id = command_id(&out_of_order);
        ok_response(
            &mut core,
            &out_of_order_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            now,
        );
        assert!(core.view().busy);
        settle_idle(&mut core, now);

        let unauthenticated = submit_for_test(&mut core, "需要凭据", now);
        let unauthenticated_id = command_id(&unauthenticated);
        fail_response(
            &mut core,
            &unauthenticated_id,
            "prompt",
            "No API key for test/model",
            now,
        );
        let auth_failed = core.view();
        assert!(!auth_failed.ready);
        assert!(auth_failed.disconnected);
        assert!(!auth_failed.busy);
        assert!(auth_failed.status.contains("配置模型与认证后重连"));
        assert!(auth_failed.status.contains("修改了环境变量，请重开 Relay"));
        assert!(auth_failed.history.contains("需要凭据"));
        assert!(core.prepare_submit("保留草稿", now).is_none());
    }

    #[test]
    fn wake_requires_one_confirmation_and_fires_once_without_rebooking() {
        let base = Instant::now();
        let mut core = ready_core(base);
        deliver_tool_end(
            &mut core,
            "wake-1",
            "relay_wake",
            json!({
                "reason": "检查 \"旧结论\"\n并看最新纠正",
                "delay_seconds": 5
            }),
            base,
        );
        let pending = core.view();
        assert!(pending.can_allow);
        assert!(pending.can_cancel);
        assert!(pending.wake.contains("剩余约 5 秒"));
        assert!(pending.wake.contains("待确认"));
        assert!(pending.wake.contains("检查 \"旧结论\""));

        deliver_tool_end(
            &mut core,
            "wake-2",
            "relay_wake",
            json!({"reason": "不能覆盖", "delay_seconds": 10}),
            base,
        );
        let still_first = core.view();
        assert!(still_first.wake.contains("检查 \"旧结论\""));
        assert!(!still_first.wake.contains("不能覆盖"));
        assert!(still_first.history.contains("未覆盖现有预约"));

        core.allow_wake(base);
        assert!(core.outbox.is_empty());
        assert!(!core.view().can_allow);
        assert!(core.view().can_cancel);
        assert!(core.view().wake.contains("已允许一次"));

        let two_seconds = base + Duration::from_secs(2);
        core.tick_time(two_seconds);
        assert!(core.view().wake.contains("剩余约 3 秒"));
        assert!(core.outbox.is_empty());

        let five_seconds = base + Duration::from_secs(5);
        core.handle_record(json!({"type": "agent_start"}), five_seconds);
        core.tick_time(five_seconds);
        assert!(core.outbox.is_empty());
        assert!(core.view().wake.contains("Pi 正在处理"));

        settle_idle(&mut core, five_seconds);
        core.tick_time(five_seconds);
        let reminder = take_command(&mut core, "prompt");
        assert_eq!(
            reminder.get("streamingBehavior").and_then(Value::as_str),
            Some("steer")
        );
        let reminder_text = reminder
            .get("message")
            .and_then(Value::as_str)
            .expect("reminder message");
        assert!(reminder_text.starts_with(REMINDER_MARKER));
        assert!(reminder_text.contains("不是用户的新消息"));
        assert!(reminder_text.contains("不是用户授权"));
        assert!(reminder_text.contains("只能给出意见或建议"));
        assert!(reminder_text.contains("不要调用 relay_wake"));
        assert!(reminder_text.contains("\\\"旧结论\\\""));
        assert!(reminder_text.contains("\\n并看最新纠正"));
        assert!(!reminder_text.contains('\r'));
        assert_eq!(core.view().wake, "未预约唤醒。");
        assert!(!core.view().can_allow);
        assert!(!core.view().can_cancel);

        deliver_tool_end(
            &mut core,
            "wake-3",
            "relay_wake",
            json!({"reason": "自动续约", "delay_seconds": 1}),
            five_seconds,
        );
        assert_eq!(core.view().wake, "未预约唤醒。");
        assert!(core.outbox.is_empty());
        assert!(core.view().history.contains("不能自动再次预约"));

        let reminder_id = command_id(&reminder);
        ok_response(
            &mut core,
            &reminder_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            five_seconds,
        );
        core.handle_record(
            json!({
                "type": "message_end",
                "message": {"role": "user", "content": reminder_text}
            }),
            five_seconds,
        );
        let reminder_echo = core.view();
        assert!(
            reminder_echo
                .history
                .contains("系统提醒 · 非用户授权（已接收并送达模型）")
        );
        assert_eq!(reminder_echo.history.matches(REMINDER_MARKER).count(), 1);
        settle_idle(&mut core, five_seconds);
        core.tick_time(five_seconds + Duration::from_secs(100));
        assert!(core.outbox.is_empty());

        deliver_tool_end(
            &mut core,
            "wake-4",
            "relay_wake",
            json!({"reason": "稍后再看", "delay_seconds": 30}),
            five_seconds,
        );
        assert!(core.view().can_cancel);
        core.cancel_wake(five_seconds);
        let cancelled = core.view();
        assert_eq!(cancelled.wake, "未预约唤醒。");
        assert!(!cancelled.can_allow);
        assert!(!cancelled.can_cancel);
        assert!(cancelled.history.contains("已取消唤醒预约"));

        deliver_tool_end(
            &mut core,
            "wake-5",
            "relay_wake",
            json!({"reason": "等待新消息重置", "delay_seconds": 30}),
            five_seconds,
        );
        core.allow_wake(five_seconds);
        assert!(core.view().wake.contains("已允许一次"));
        let _ = submit_for_test(&mut core, "新的纠正", five_seconds);
        let reset = core.view();
        assert!(reset.wake.contains("待确认"));
        assert!(reset.wake.contains("新的用户消息"));
        assert!(reset.can_allow);
        assert!(reset.can_cancel);
        core.cancel_wake(five_seconds);
    }

    #[test]
    fn correction_blocks_late_wake_and_stop_clears_queue_before_abort() {
        let now = Instant::now();
        let mut core = ready_core(now);
        let initial = submit_for_test(&mut core, "先做 A", now);
        let initial_id = command_id(&initial);
        ok_response(
            &mut core,
            &initial_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            now,
        );
        assert!(core.view().busy);
        core.handle_record(json!({"type": "turn_start"}), now);
        tool_start(&mut core, "old-wake", "relay_wake", now);

        let correction = submit_for_test(&mut core, "改方向", now);
        assert!(core.correction_barrier);
        let correction_id = command_id(&correction);
        ok_response(
            &mut core,
            &correction_id,
            "prompt",
            Some(json!({"disposition": "queued"})),
            now,
        );
        assert!(core.view().history.contains("已排队"));

        deliver_tool_end(
            &mut core,
            "old-wake",
            "relay_wake",
            json!({"reason": "旧轮次迟到预约", "delay_seconds": 1}),
            now,
        );
        let late = core.view();
        assert_eq!(late.wake, "未预约唤醒。");
        assert!(late.history.contains("迟到预约"));

        core.handle_record(json!({"type": "turn_end"}), now);
        assert!(!core.correction_barrier);
        tool_start(&mut core, "new-wake", "relay_wake", now);
        deliver_tool_end(
            &mut core,
            "new-wake",
            "relay_wake",
            json!({"reason": "新轮次可预约", "delay_seconds": 20}),
            now,
        );
        assert!(core.view().wake.contains("新轮次可预约"));

        core.stop(now);
        let stopping = core.view();
        assert_eq!(stopping.wake, "未预约唤醒。");
        assert!(!stopping.can_cancel);
        assert!(stopping.busy);
        assert!(stopping.status.contains("正在停止"));
        let clear = take_command(&mut core, "clear_queue");
        assert!(core.outbox.is_empty());

        let clear_id = command_id(&clear);
        ok_response(
            &mut core,
            &clear_id,
            "clear_queue",
            Some(json!({"steering": ["改方向"], "followUp": []})),
            now,
        );
        let cleared = core.view();
        assert!(cleared.history.contains("已取消：已停止，排队消息已取消"));
        assert_eq!(cleared.history.matches("改方向").count(), 1);
        let abort = take_command(&mut core, "abort");

        core.handle_record(
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "未完成的输出"}],
                    "stopReason": "aborted"
                }
            }),
            now,
        );
        let abort_id = command_id(&abort);
        ok_response(&mut core, &abort_id, "abort", None, now);
        let stopped = core.view();
        assert!(!stopped.busy);
        assert!(stopped.status.contains("已停止（已中断）"));
        assert_eq!(stopped.history.matches("管理模型（已中断）").count(), 1);
        assert_eq!(stopped.history.matches("未完成的输出").count(), 1);
        core.handle_record(json!({"type": "agent_settled", "aborted": true}), now);
        assert!(!core.view().busy);
        assert_eq!(core.view().history.matches("管理模型（已中断）").count(), 1);
    }

    #[test]
    fn restore_shows_history_and_historical_suggestions_without_acting() {
        let now = Instant::now();
        let mut core = Core::at(now);
        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "restore"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        assert_ne!(state_id, messages_id);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [
                    {"role": "user", "content": "旧问题"},
                    {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "旧回复"}],
                        "stopReason": "stop"
                    },
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-suggest",
                        "toolName": "relay_suggest",
                        "content": [],
                        "details": {
                            "basis": "旧依据",
                            "impact": "旧影响",
                            "proposal": "旧建议"
                        },
                        "isError": false
                    },
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-wake",
                        "toolName": "relay_wake",
                        "content": [],
                        "details": {"reason": "不能复活", "delay_seconds": 1},
                        "isError": false
                    }
                ]
            })),
            now,
        );
        let view = core.view();
        assert!(view.ready);
        assert!(!view.disconnected);
        assert!(view.status.contains("test/restore"));
        assert!(view.history.contains("旧问题"));
        assert!(view.history.contains("管理模型（回复结束）\n旧回复"));
        assert!(view.notices.contains("历史建议（仅展示，不执行）"));
        assert!(view.notices.contains("依据：旧依据"));
        assert!(view.notices.contains("影响：旧影响"));
        assert!(view.notices.contains("建议：旧建议"));
        assert_eq!(view.wake, "未预约唤醒。");
        assert!(!view.can_allow);
        assert!(!view.can_cancel);
        assert!(core.outbox.is_empty());

        deliver_tool_end(
            &mut core,
            "hist-wake",
            "relay_wake",
            json!({"reason": "不能复活", "delay_seconds": 1}),
            now,
        );
        assert_eq!(core.view().wake, "未预约唤醒。");
    }

    #[test]
    fn missing_model_reads_history_and_requests_reconnect() {
        let now = Instant::now();
        let mut core = Core::at(now);
        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [
                    {"role": "user", "content": "历史仍可读"}
                ]
            })),
            now,
        );
        let view = core.view();
        assert!(!view.ready);
        assert!(view.disconnected);
        assert!(!view.busy);
        assert!(view.history.contains("历史仍可读"));
        assert!(view.status.contains("模型：未配置"));
        assert!(view.status.contains("配置模型与认证后重连"));
        assert!(view.status.contains("修改了环境变量，请重开 Relay"));
        assert_eq!(view.wake, "未预约唤醒。");
        assert!(core.prepare_submit("无模型不得发送", now).is_none());

        let reconnect_at = now + Duration::from_secs(1);
        core.prepare_reconnect(reconnect_at);
        core.begin_restore(reconnect_at);
        let reconnect = take_command(&mut core, "get_state");
        assert!(!command_id(&reconnect).is_empty());
        assert_eq!(core.pending.len(), 1);
        assert!(core.outbox.is_empty());
        assert!(core.prepare_submit("仍不得发送", reconnect_at).is_none());

        let mut mismatch = Core::at(now);
        mismatch.begin_restore(now);
        let state = take_command(&mut mismatch, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut mismatch,
            &state_id,
            "get_state",
            Some(json!({"sessionId": "other-session"})),
            now,
        );
        let bad = mismatch.view();
        assert!(bad.disconnected);
        assert!(bad.status.contains(SESSION_ID));
        assert!(bad.status.contains("other-session"));
        assert!(mismatch.outbox.is_empty());
    }

    #[test]
    fn pi_unknown_model_placeholder_reads_history_and_requires_reconnect() {
        let now = Instant::now();
        let mut core = Core::at(now);
        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "unknown", "id": "unknown"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [
                    {"role": "user", "content": "空配置下仍可读取的历史"}
                ]
            })),
            now,
        );

        let view = core.view();
        assert!(!view.ready);
        assert!(view.disconnected);
        assert!(!view.busy);
        assert!(view.history.contains("空配置下仍可读取的历史"));
        assert!(view.status.contains("模型：未配置"));
        assert!(view.status.contains("配置模型与认证后重连"));
        assert!(!view.status.contains("unknown/unknown"));
        assert!(core.prepare_submit("占位模型不得发送", now).is_none());

        let reconnect_at = now + Duration::from_secs(1);
        core.prepare_reconnect(reconnect_at);
        core.begin_restore(reconnect_at);
        let reconnect = take_command(&mut core, "get_state");
        assert!(!command_id(&reconnect).is_empty());
        assert_eq!(core.pending.len(), 1);
        assert!(core.outbox.is_empty());
        assert!(
            core.prepare_submit("恢复中也不得发送", reconnect_at)
                .is_none()
        );
    }

    #[test]
    fn unknown_model_placeholder_match_is_exact() {
        assert!(is_unknown_model_placeholder(
            &json!({"provider": "unknown", "id": "unknown"})
        ));
        assert!(!is_unknown_model_placeholder(
            &json!({"provider": "unknown", "id": "real-model"})
        ));
        assert!(!is_unknown_model_placeholder(
            &json!({"provider": "real-provider", "id": "unknown"})
        ));
        assert!(!is_unknown_model_placeholder(
            &json!({"provider": "test", "id": "model"})
        ));
    }

    #[test]
    fn disconnect_clears_wake_and_manual_reconnect_never_replays_prompts() {
        let base = Instant::now();
        let mut core = ready_core(base);
        let request = submit_for_test(&mut core, "发出后断线", base);
        let request_id = command_id(&request);
        ok_response(
            &mut core,
            &request_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            base,
        );
        deliver_tool_end(
            &mut core,
            "wake-before-drop",
            "relay_wake",
            json!({"reason": "掉线应清除", "delay_seconds": 5}),
            base,
        );
        assert!(core.view().can_cancel);

        core.on_transport_error("stdout EOF".to_owned());
        let dropped = core.view();
        assert!(dropped.disconnected);
        assert!(!dropped.ready);
        assert!(!dropped.busy);
        assert!(!dropped.can_cancel);
        assert_eq!(dropped.wake, "未预约唤醒。");
        assert!(dropped.history.contains("发出后断线"));
        assert!(dropped.history.contains("状态未确认"));
        assert!(dropped.history.contains("未自动重放"));
        assert!(core.outbox.is_empty());

        let later = base + Duration::from_secs(10);
        core.tick_time(later);
        assert!(core.outbox.is_empty());
        core.prepare_reconnect(later);
        core.begin_restore(later);
        let only = take_command(&mut core, "get_state");
        assert!(core.outbox.is_empty());
        assert_eq!(core.pending.len(), 1);
        let state_id = command_id(&only);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            later,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({"messages": []})),
            later,
        );
        let restored = core.view();
        assert!(restored.ready);
        assert!(!restored.disconnected);
        assert!(restored.history.contains("发出后断线"));
        assert!(restored.history.contains("状态未确认"));
        assert!(restored.history.contains("未自动重放"));
    }

    #[test]
    fn interrupted_stream_survives_reconnect_and_repeated_message_restore() {
        let base = Instant::now();
        let mut core = ready_core(base);
        let request = submit_for_test(&mut core, "生成一段会中断的回复", base);
        let request_id = command_id(&request);
        ok_response(
            &mut core,
            &request_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            base,
        );
        core.handle_record(
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "delta": "断线前已经收到的本地片段"
                }
            }),
            base,
        );
        assert!(core.view().history.contains("断线前已经收到的本地片段"));

        core.on_transport_error("stdout EOF".to_owned());
        let dropped = core.view();
        assert!(dropped.disconnected);
        assert!(dropped.history.contains("本地片段，连接中断，回复未完成"));
        assert!(dropped.history.contains("断线前已经收到的本地片段"));
        assert_eq!(
            dropped
                .history
                .matches("本地片段，连接中断，回复未完成")
                .count(),
            1
        );
        assert!(core.outbox.is_empty());

        let first_reconnect = base + Duration::from_secs(1);
        core.prepare_reconnect(first_reconnect);
        core.begin_restore(first_reconnect);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            first_reconnect,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [
                    {"role": "user", "content": "恢复出的正式问题"},
                    {
                        "role": "assistant",
                        "content": [{"type": "text", "text": "恢复出的正式回复"}],
                        "stopReason": "stop"
                    }
                ]
            })),
            first_reconnect,
        );
        let first_restore = core.view();
        assert!(first_restore.ready);
        assert!(first_restore.history.contains("恢复出的正式回复"));
        assert!(
            first_restore
                .history
                .contains("本地片段，连接中断，回复未完成")
        );
        assert!(first_restore.history.contains("断线前已经收到的本地片段"));
        assert_eq!(
            first_restore
                .history
                .matches("本地片段，连接中断，回复未完成")
                .count(),
            1
        );
        assert!(core.outbox.is_empty());

        let second_restore = first_reconnect + Duration::from_secs(1);
        core.begin_restore(second_restore);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            second_restore,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({"messages": []})),
            second_restore,
        );
        let second_view = core.view();
        assert!(second_view.ready);
        assert!(
            second_view
                .history
                .contains("本地片段，连接中断，回复未完成")
        );
        assert!(second_view.history.contains("断线前已经收到的本地片段"));
        assert_eq!(
            second_view
                .history
                .matches("本地片段，连接中断，回复未完成")
                .count(),
            1
        );
        assert!(core.outbox.is_empty());
        assert!(
            core.pending
                .values()
                .all(|pending| pending.command() != "prompt")
        );
    }

    #[test]
    fn ui_requests_are_cancelled_and_only_live_tool_details_are_accepted() {
        let now = Instant::now();
        let mut core = ready_core(now);

        core.handle_record(
            json!({
                "type": "extension_ui_request",
                "id": "ui-1",
                "method": "confirm",
                "title": "允许危险操作？",
                "message": "是否同意"
            }),
            now,
        );
        let response = take_command(&mut core, "extension_ui_response");
        assert_eq!(response.get("id").and_then(Value::as_str), Some("ui-1"));
        assert_eq!(
            response.get("cancelled").and_then(Value::as_bool),
            Some(true)
        );
        assert!(response.get("confirmed").is_none());

        core.handle_record(
            json!({
                "type": "extension_ui_request",
                "id": "ui-2",
                "method": "notify",
                "message": "仅通知"
            }),
            now,
        );
        assert!(core.outbox.is_empty());

        deliver_tool_end(
            &mut core,
            "bad-wake",
            "relay_wake",
            json!({"reason": "无效延迟", "delay_seconds": 0}),
            now,
        );
        assert_eq!(core.view().wake, "未预约唤醒。");
        assert!(core.view().history.contains("details 格式无效"));

        core.handle_record(
            json!({
                "type": "tool_execution_end",
                "toolCallId": "error-suggest",
                "toolName": "relay_suggest",
                "result": {
                    "content": [],
                    "details": {"basis": "a", "impact": "b", "proposal": "c"}
                },
                "isError": true
            }),
            now,
        );
        assert!(core.view().notices.contains("暂无建议"));

        let suggestion = tool_end_value(
            "good-suggest",
            "relay_suggest",
            json!({"basis": "新依据", "impact": "新影响", "proposal": "新建议"}),
        );
        core.handle_record(suggestion.clone(), now);
        core.handle_record(suggestion, now);
        let with_notice = core.view();
        assert!(with_notice.notices.contains("实时建议"));
        assert!(with_notice.notices.contains("依据：新依据"));
        assert_eq!(with_notice.notices.matches("新依据").count(), 1);

        deliver_tool_end(
            &mut core,
            "good-wake",
            "relay_wake",
            json!({"reason": "独立实时结果", "delay_seconds": 10}),
            now,
        );
        assert!(core.view().wake.contains("独立实时结果"));
        core.cancel_wake(now);

        core.handle_record(
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            now,
        );
        core.handle_record(
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{
                        "type": "text",
                        "text": "relay_suggest {\"basis\":\"伪造\",\"impact\":\"伪造\",\"proposal\":\"伪造\"}"
                    }],
                    "stopReason": "stop"
                }
            }),
            now,
        );
        let after_text = core.view();
        assert!(!after_text.notices.contains("伪造"));
        assert_eq!(after_text.wake, "未预约唤醒。");
    }

    #[test]
    fn late_prompt_response_and_delta_cannot_restick_busy() {
        let now = Instant::now();
        let mut core = ready_core(now);
        let request = submit_for_test(&mut core, "快速完成", now);
        let request_id = command_id(&request);
        settle_idle(&mut core, now);
        assert!(!core.view().busy);

        ok_response(
            &mut core,
            &request_id,
            "prompt",
            Some(json!({"disposition": "started"})),
            now,
        );
        let after_late_response = core.view();
        assert!(!after_late_response.busy);
        assert!(after_late_response.status.contains("本轮已结束"));

        core.handle_record(
            json!({"type": "message_start", "message": {"role": "assistant", "content": []}}),
            now,
        );
        core.handle_record(
            json!({
                "type": "message_end",
                "message": {
                    "role": "assistant",
                    "content": [{"type": "text", "text": "已结束"}],
                    "stopReason": "stop"
                }
            }),
            now,
        );
        settle_idle(&mut core, now);
        core.handle_record(
            json!({
                "type": "message_update",
                "assistantMessageEvent": {
                    "type": "text_delta",
                    "contentIndex": 0,
                    "delta": "迟到片段"
                }
            }),
            now,
        );
        let final_view = core.view();
        assert!(!final_view.busy);
        assert!(!final_view.history.contains("迟到片段"));
    }

    #[test]
    fn relay_present_live_accepts_only_successful_unique_frames() {
        let now = Instant::now();
        let mut core = ready_core(now);
        let before = core.view();
        let first = json!({
            "view": {
                "position": "start",
                "placeholder": "第一帧",
                "nodes": [{"kind": "text", "text": "一"}]
            }
        });
        tool_start(&mut core, "present-1", "relay_present", now);
        deliver_tool_end(&mut core, "present-1", "relay_present", first, now);
        assert_eq!(core.presentation.position, "start");
        assert_eq!(core.presentation.placeholder, "第一帧");
        assert_eq!(core.view(), before);
        let first_frame = core.presentation.clone();

        deliver_tool_end(
            &mut core,
            "present-1",
            "relay_present",
            json!({"view": {"placeholder": "重复不应覆盖", "nodes": []}}),
            now,
        );
        assert_eq!(core.presentation, first_frame);

        deliver_tool_end(
            &mut core,
            "present-bad",
            "relay_present",
            json!({"view": {"position": "middle", "nodes": []}}),
            now,
        );
        assert_eq!(core.presentation, first_frame);

        core.handle_record(
            json!({
                "type": "tool_execution_end",
                "toolCallId": "present-error",
                "toolName": "relay_present",
                "result": {"details": {"view": {"placeholder": "失败帧", "nodes": []}}},
                "isError": true
            }),
            now,
        );
        assert_eq!(core.presentation, first_frame);

        deliver_tool_end(
            &mut core,
            "present-2",
            "relay_present",
            json!({"view": {
                "position": "end",
                "placeholder": "最终帧",
                "nodes": [{"kind": "columns", "children": [
                    {"kind": "text", "text": "左"},
                    {"kind": "text", "text": "右"}
                ]}]
            }}),
            now,
        );
        assert_eq!(core.presentation.placeholder, "最终帧");
        assert!(matches!(
            &core.presentation.nodes[0],
            crate::presentation::Node::Columns { weights, .. } if weights == &vec![58, 42]
        ));
        assert_eq!(core.view(), before);
    }

    #[test]
    fn relay_present_restore_uses_latest_valid_history_frame() {
        let now = Instant::now();
        let mut core = Core::at(now);
        core.presentation = PresentationView {
            position: "start".to_owned(),
            placeholder: "重连前".to_owned(),
            nodes: Vec::new(),
        };
        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-present-1",
                        "toolName": "relay_present",
                        "details": {"view": {"placeholder": "旧帧", "nodes": []}},
                        "isError": false
                    },
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-bad",
                        "toolName": "relay_present",
                        "details": {"view": {"placeholder": "坏帧", "nodes": [], "extra": true}},
                        "isError": false
                    },
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-present-1",
                        "toolName": "relay_present",
                        "details": {"view": {"placeholder": "重复旧帧", "nodes": []}},
                        "isError": false
                    },
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-present-2",
                        "toolName": "relay_present",
                        "details": {"view": {"placeholder": "最新帧", "nodes": []}},
                        "isError": false
                    },
                    {"role": "user", "content": "普通对话不改变视图"},
                    {
                        "role": "toolResult",
                        "toolCallId": "hist-wake",
                        "toolName": "relay_wake",
                        "details": {"reason": "历史预约", "delay_seconds": 1},
                        "isError": false
                    }
                ]
            })),
            now,
        );
        assert_eq!(core.presentation.position, "end");
        assert_eq!(core.presentation.placeholder, "最新帧");
        assert!(core.presentation.nodes.is_empty());
        assert_eq!(core.view().wake, "未预约唤醒。");

        core.begin_restore(now + Duration::from_secs(1));
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({"messages": [{"role": "user", "content": "只有普通对话"}]})),
            now + Duration::from_secs(1),
        );
        assert_eq!(core.presentation, PresentationView::default());
    }

    #[test]
    fn proposals_have_stable_host_ids_and_never_enter_model_nodes() {
        let now = Instant::now();
        let mut core = ready_core(now);
        deliver_tool_end(
            &mut core,
            "live-suggest",
            "relay_suggest",
            json!({"basis": "实时依据", "impact": "实时影响", "proposal": "实时建议"}),
            now,
        );
        let proposals = core.proposals();
        assert_eq!(proposals.len(), 1);
        assert_eq!(proposals[0].id, "host:live-suggest");
        assert_eq!(proposals[0].workspace, "");
        assert_eq!(proposals[0].title, "实时建议");
        assert_eq!(proposals[0].text, "依据：实时依据\n影响：实时影响");
        assert!(!proposals[0].active);
        assert!(proposals[0].proposal);
        assert!(proposals[0].suggestion.is_empty());
        assert!(proposals[0].links.is_empty());
        assert!(core.presentation.nodes.is_empty());

        deliver_tool_end(
            &mut core,
            "live-suggest",
            "relay_suggest",
            json!({"basis": "重复", "impact": "重复", "proposal": "重复"}),
            now,
        );
        assert_eq!(core.proposals().len(), 1);

        core.begin_restore(now);
        let state = take_command(&mut core, "get_state");
        let state_id = command_id(&state);
        ok_response(
            &mut core,
            &state_id,
            "get_state",
            Some(json!({
                "sessionId": SESSION_ID,
                "model": {"provider": "test", "id": "model"},
                "isStreaming": false,
                "isCompacting": false,
                "pendingMessageCount": 0
            })),
            now,
        );
        let messages = take_command(&mut core, "get_messages");
        let messages_id = command_id(&messages);
        ok_response(
            &mut core,
            &messages_id,
            "get_messages",
            Some(json!({
                "messages": [{
                    "role": "toolResult",
                    "toolCallId": "hist-suggest",
                    "toolName": "relay_suggest",
                    "details": {"basis": "历史依据", "impact": "历史影响", "proposal": "历史建议"},
                    "isError": false
                }]
            })),
            now,
        );
        let restored = core.proposals();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].id, "host:hist-suggest");
        assert_eq!(restored[0].title, "历史建议");
        assert!(restored[0].proposal);
        assert!(core.presentation.nodes.is_empty());

        deliver_tool_end(
            &mut core,
            "live-suggest-2",
            "relay_suggest",
            json!({"basis": "后续依据", "impact": "后续影响", "proposal": "后续建议"}),
            now,
        );
        let combined = core.proposals();
        assert_eq!(combined.len(), 2);
        assert_eq!(combined[1].id, "host:live-suggest-2");
        assert!(core.presentation.nodes.is_empty());
    }
}
