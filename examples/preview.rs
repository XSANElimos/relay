#[path = "../src/desktop.rs"]
#[allow(dead_code)]
mod desktop;
#[path = "../src/manager.rs"]
mod manager;
#[path = "../src/pi.rs"]
mod pi;
#[path = "../src/presentation.rs"]
mod presentation;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/widgets.rs"]
mod widgets;

use iced::widget::text_editor::{Action as EditorAction, Edit, Motion};
use iced::widget::{Id as WidgetId, operation};
use iced::{Element, Font, Size, Subscription, Task, Theme, window};
use presentation::{Item, Node, View};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const EXPECTED_MODEL: &str = "relay-local/relay-smoke-model";
const EXPECTED_PROVIDER: &str = "relay-local";
const EXPECTED_MODEL_ID: &str = "relay-smoke-model";
const EXPECTED_API_KEY: &str = "loopback-only-fixture";
const EVIDENCE_OWNER: &str = "tests/iced_smoke.py";
const TEMP_OWNER: &str = "tests/pi_fixtures.py";
const EVIDENCE_MARKER: &str = ".relay-preview-owned.json";
const TEMP_MARKER: &str = ".relay-smoke-owned.json";

const FORMAL_WINDOW_SIZE: Size = Size::new(1080.0, 740.0);
const FORMAL_MIN_SIZE: Size = Size::new(480.0, 420.0);
const WIDE_SIZE: Size = Size::new(1068.0, 624.0);
const NARROW_SIZE: Size = Size::new(540.0, 760.0);
const FORMAL_FONT: &str = "Microsoft YaHei UI";
const COMPOSER_ID: &str = "composer";
const SCALED_MODE: &str = "scale-1.5x";
const PREVIEW_SCALE_FACTOR: f32 = 1.5;
const SCRIPT_TICK: Duration = Duration::from_millis(100);
const IDLE_DURATION: Duration = Duration::from_millis(2400);
const STABLE_TICKS: u32 = 2;
const MAX_RUNTIME: Duration = Duration::from_secs(40);

const FIRST_PROMPT: &str = "展示全局工作";
const PROJECT_DRAFT: &str = "项目草稿用于切换检查";
const GLOBAL_DRAFT: &str = "全局草稿用于切换检查";
const SECOND_BODY: &str = "先用日常入口复测";
const THIRD_BODY: &str = "只核对，不修改";
const SELECTION_NEEDLE: &str = "核对";
const GLOBAL_SCOPE: &str = "全局";
const PROJECT_SCOPE: &str = "BLTINC";
const EXPECTED_ANCHOR_LABEL: &str = "核对日常版更新 · 先用你平时的入口复测。";

const REPLY_AFTER_INITIAL: &str = "已更新工作台。";
const REPLY_AFTER_UPDATED: &str = "修改暂停，采样继续。";
const REPLY_AFTER_INVALID: &str = "已保留当前工作台。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewMode {
    Normal,
    Scaled,
}

impl PreviewMode {
    fn from_env() -> Result<Self, String> {
        match std::env::var("RELAY_PREVIEW_MODE") {
            Ok(value) if value == SCALED_MODE => Ok(Self::Scaled),
            Ok(value) => Err(format!(
                "RELAY_PREVIEW_MODE 只能为 {SCALED_MODE:?} 或省略，实际为 {value:?}"
            )),
            Err(std::env::VarError::NotPresent) => Ok(Self::Normal),
            Err(std::env::VarError::NotUnicode(_)) => {
                Err("RELAY_PREVIEW_MODE 不是有效 Unicode".to_owned())
            }
        }
    }

    fn timeline_name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Scaled => SCALED_MODE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SafetyGuard {
    evidence_dir: PathBuf,
    run_id: String,
    mode: PreviewMode,
}

impl SafetyGuard {
    fn verify() -> Result<Self, String> {
        let model = required_env("RELAY_MODEL")?;
        if model != EXPECTED_MODEL {
            return Err(format!(
                "RELAY_MODEL 必须是测试模型 {EXPECTED_MODEL:?}，实际为 {model:?}"
            ));
        }

        let theme = required_env("RELAY_THEME")?;
        if !matches!(theme.as_str(), "light" | "dark") {
            return Err(format!(
                "RELAY_THEME 只能是 light 或 dark，实际为 {theme:?}"
            ));
        }

        if required_env("PI_OFFLINE")? != "1" {
            return Err("PI_OFFLINE 必须为 1".to_owned());
        }

        let relay_home = canonical_existing_dir("RELAY_HOME")?;
        let agent_dir = canonical_existing_dir("PI_CODING_AGENT_DIR")?;
        let evidence_dir = canonical_existing_dir("RELAY_EVIDENCE_DIR")?;
        if relay_home == agent_dir {
            return Err("RELAY_HOME 与 PI_CODING_AGENT_DIR 不能指向同一目录".to_owned());
        }

        let evidence_root = fs::canonicalize(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("iced-evidence"),
        )
        .map_err(|error| format!("无法确认 target/iced-evidence 根目录：{error}"))?;
        if evidence_dir == evidence_root || !evidence_dir.starts_with(&evidence_root) {
            return Err(format!(
                "RELAY_EVIDENCE_DIR 必须是 {:?} 下独立子目录，实际为 {:?}",
                evidence_root, evidence_dir
            ));
        }

        let evidence_marker = read_json(&evidence_dir.join(EVIDENCE_MARKER))?;
        if json_str(&evidence_marker, "owner")? != EVIDENCE_OWNER {
            return Err("证据目录归属标记 owner 不符".to_owned());
        }
        if json_str(&evidence_marker, "model")? != EXPECTED_MODEL {
            return Err("证据目录归属标记 model 不符".to_owned());
        }
        let run_id = json_str(&evidence_marker, "run_id")?.to_owned();
        if run_id.trim().is_empty() {
            return Err("证据目录归属标记缺少 run_id".to_owned());
        }

        let (smoke_root, smoke_run_id) = find_smoke_root(&relay_home)?;
        if !agent_dir.starts_with(&smoke_root) {
            return Err("PI_CODING_AGENT_DIR 不在同一个隔离临时根目录内".to_owned());
        }
        if smoke_run_id != run_id {
            return Err("Pi 隔离目录与证据目录的 run_id 不一致".to_owned());
        }

        let mode = PreviewMode::from_env()?;
        verify_models_config(&agent_dir)?;
        Ok(Self {
            evidence_dir,
            run_id,
            mode,
        })
    }

    fn ensure_fresh_evidence(&self) -> Result<(), String> {
        let path = self.evidence_dir.join(self.mode.shot_kind().file_name());
        if path.exists() {
            return Err(format!("拒绝覆盖已有证据文件：{path:?}"));
        }
        Ok(())
    }
}

fn required_env(name: &str) -> Result<String, String> {
    let value = std::env::var(name).map_err(|_| format!("缺少环境变量 {name}"))?;
    if value.trim().is_empty() {
        return Err(format!("环境变量 {name} 为空"));
    }
    Ok(value)
}

fn canonical_existing_dir(name: &str) -> Result<PathBuf, String> {
    let value = required_env(name)?;
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return Err(format!("环境变量 {name} 必须是绝对路径"));
    }
    let canonical = fs::canonicalize(&path)
        .map_err(|error| format!("环境变量 {name} 指向的目录不可用：{error}"))?;
    if !canonical.is_dir() {
        return Err(format!("环境变量 {name} 不是目录"));
    }
    Ok(canonical)
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let bytes = fs::read(path).map_err(|error| format!("无法读取 {path:?}：{error}"))?;
    serde_json::from_slice(&bytes).map_err(|error| format!("{path:?} 不是合法 JSON：{error}"))
}

fn json_str<'a>(value: &'a serde_json::Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("{key} 必须是非空字符串"))
}

fn find_smoke_root(start: &Path) -> Result<(PathBuf, String), String> {
    for ancestor in start.ancestors().take(8) {
        let marker_path = ancestor.join(TEMP_MARKER);
        if !marker_path.is_file() {
            continue;
        }
        let marker = read_json(&marker_path)?;
        if json_str(&marker, "owner")? != TEMP_OWNER {
            return Err(format!("{marker_path:?} owner 不符"));
        }
        let run_id = json_str(&marker, "run_id")?.to_owned();
        if run_id.is_empty() {
            return Err(format!("{marker_path:?} 缺少 run_id"));
        }
        return Ok((ancestor.to_path_buf(), run_id));
    }
    Err(format!(
        "{start:?} 的上级目录缺少 {TEMP_MARKER} 隔离归属标记"
    ))
}

fn verify_models_config(agent_dir: &Path) -> Result<(), String> {
    let config = read_json(&agent_dir.join("models.json"))?;
    let provider = config
        .get("providers")
        .and_then(|value| value.get(EXPECTED_PROVIDER))
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "models.json 缺少 relay-local 测试提供方".to_owned())?;
    let base_url = provider
        .get("baseUrl")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "测试提供方缺少 baseUrl".to_owned())?;
    if !is_loopback_base_url(base_url) {
        return Err(format!(
            "测试提供方 baseUrl 必须指向 127.0.0.1 回环，实际为 {base_url:?}"
        ));
    }
    if provider.get("api").and_then(serde_json::Value::as_str) != Some("openai-completions") {
        return Err("测试提供方 api 必须是 openai-completions".to_owned());
    }
    if provider.get("apiKey").and_then(serde_json::Value::as_str) != Some(EXPECTED_API_KEY) {
        return Err("测试提供方 apiKey 不是回环专用占位值".to_owned());
    }
    if provider
        .get("authHeader")
        .and_then(serde_json::Value::as_bool)
        != Some(false)
    {
        return Err("测试提供方 authHeader 必须为 false".to_owned());
    }
    let models = provider
        .get("models")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "测试提供方缺少 models 数组".to_owned())?;
    let has_model = models.iter().any(|model| {
        model.get("id").and_then(serde_json::Value::as_str) == Some(EXPECTED_MODEL_ID)
    });
    if !has_model {
        return Err("models.json 缺少 relay-smoke-model 测试模型".to_owned());
    }
    Ok(())
}

fn is_loopback_base_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://127.0.0.1:") else {
        return false;
    };
    let (port, path) = rest.split_once('/').unwrap_or((rest, ""));
    matches!(
        port.parse::<u16>(),
        Ok(value) if value > 0
    ) && matches!(path, "" | "v1" | "v1/")
}

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn die(message: impl AsRef<str>) -> ! {
    eprintln!("iced preview 拒绝启动：{}", message.as_ref());
    let _ = std::io::stderr().flush();
    std::process::exit(2);
}

#[derive(Debug, Clone, Serialize)]
struct ScreenshotRecord {
    file: String,
    saved_unix_ms: u64,
    physical_width: u32,
    physical_height: u32,
    scale_factor: f32,
    logical_width: f32,
    logical_height: f32,
}

#[derive(Debug, Clone, Serialize)]
struct WindowSizeRecord {
    width: f32,
    height: f32,
}

#[derive(Debug, Clone, Serialize)]
struct IdleWindow {
    name: String,
    start_unix_ms: u64,
    end_unix_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
struct Timeline {
    run_id: String,
    model: String,
    mode: String,
    default_font: String,
    started_unix_ms: u64,
    window_ready_unix_ms: Option<u64>,
    startup_window_size: Option<WindowSizeRecord>,
    screenshots: BTreeMap<String, ScreenshotRecord>,
    idle_windows: Vec<IdleWindow>,
    checks: Vec<String>,
    completed: bool,
    finished_unix_ms: Option<u64>,
    error: Option<String>,
}

impl Timeline {
    fn new(guard: &SafetyGuard, started_unix_ms: u64) -> Self {
        Self {
            run_id: guard.run_id.clone(),
            model: EXPECTED_MODEL.to_owned(),
            mode: guard.mode.timeline_name().to_owned(),
            default_font: FORMAL_FONT.to_owned(),
            started_unix_ms,
            window_ready_unix_ms: None,
            startup_window_size: None,
            screenshots: BTreeMap::new(),
            idle_windows: Vec::new(),
            checks: Vec::new(),
            completed: false,
            finished_unix_ms: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotKind {
    Empty,
    Initial,
    Updated,
    Narrow,
    Invalid,
    Scaled,
}

impl ShotKind {
    fn file_name(self) -> &'static str {
        match self {
            Self::Empty => "empty.png",
            Self::Initial => "initial.png",
            Self::Updated => "updated.png",
            Self::Narrow => "narrow.png",
            Self::Invalid => "invalid.png",
            Self::Scaled => "scaled-1.5x.png",
        }
    }

    fn idle_kind(self) -> Option<IdleKind> {
        match self {
            Self::Empty => Some(IdleKind::Empty),
            Self::Initial => Some(IdleKind::Initial),
            Self::Updated => Some(IdleKind::Updated),
            Self::Narrow => Some(IdleKind::Narrow),
            Self::Invalid => Some(IdleKind::Invalid),
            Self::Scaled => None,
        }
    }
}

impl PreviewMode {
    fn shot_kind(self) -> ShotKind {
        match self {
            Self::Normal => ShotKind::Empty,
            Self::Scaled => ShotKind::Scaled,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusProbe {
    InitialView,
    EditSelectionBeforeReflow,
    AfterReflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleKind {
    Empty,
    Initial,
    Updated,
    Narrow,
    Invalid,
}

impl IdleKind {
    fn name(self) -> &'static str {
        match self {
            Self::Empty => "after-empty",
            Self::Initial => "after-initial",
            Self::Updated => "after-updated",
            Self::Narrow => "after-narrow",
            Self::Invalid => "after-invalid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    WaitWindow,
    AwaitInitialSize,
    SettlingInitialResize,
    WaitEmpty,
    WaitScreenshot(ShotKind),
    Idle(IdleKind),
    WaitInitial,
    ProbeInitialFocus,
    WaitUpdated,
    ProbeUpdatedFocus,
    ResizeNarrow,
    AwaitNarrowSize,
    SettleNarrow,
    ResizeWide,
    AwaitRestoredSize,
    SettleWide,
    WaitInvalid,
    Done,
}

#[derive(Debug, Clone)]
enum Message {
    Desktop(desktop::Msg),
    Tick,
    WindowFound(Option<window::Id>),
    Screenshot {
        kind: ShotKind,
        image: window::Screenshot,
    },
    InitialSize(Size),
    NarrowSize(Size),
    RestoredSize(Size),
    Focus {
        probe: FocusProbe,
        focused: bool,
    },
}

struct Preview {
    app: desktop::App,
    guard: SafetyGuard,
    timeline: Timeline,
    stage: Stage,
    window_id: Option<window::Id>,
    started_at: Instant,
    stage_ticks: u32,
    stable_ticks: u32,
    size_retries: u8,
    active_idle: Option<(String, u64, Instant)>,
    updated_view: Option<View>,
}

impl Preview {
    fn boot() -> (Self, Task<Message>) {
        let guard = SafetyGuard::verify().unwrap_or_else(|error| die(error));
        guard
            .ensure_fresh_evidence()
            .unwrap_or_else(|error| die(error));
        let started_unix_ms = epoch_ms();
        let (app, desktop_tasks) = desktop::boot();
        let state = Self {
            app,
            timeline: Timeline::new(&guard, started_unix_ms),
            guard,
            stage: Stage::WaitWindow,
            window_id: None,
            started_at: Instant::now(),
            stage_ticks: 0,
            stable_ticks: 0,
            size_retries: 0,
            active_idle: None,
            updated_view: None,
        };
        if let Err(error) = state.write_timeline() {
            die(error);
        }
        println!(
            "preview started run_id={} evidence={}",
            state.guard.run_id,
            state.guard.evidence_dir.display()
        );
        let tasks = Task::batch([
            desktop_tasks.map(Message::Desktop),
            window::latest().map(Message::WindowFound),
        ]);
        (state, tasks)
    }

    fn view<'a>(state: &'a Self) -> Element<'a, Message> {
        widgets::view(&state.app).map(Message::Desktop)
    }

    fn theme(state: &Self) -> Theme {
        desktop::theme(&state.app)
    }

    fn subscription(state: &Self) -> Subscription<Message> {
        Subscription::batch([
            desktop::subscription(&state.app).map(Message::Desktop),
            iced::time::every(SCRIPT_TICK).map(|_| Message::Tick),
        ])
    }

    fn update(state: &mut Self, message: Message) -> Task<Message> {
        match message {
            Message::Desktop(message) => {
                desktop::update(&mut state.app, message).map(Message::Desktop)
            }
            Message::Tick => state.on_tick(),
            Message::WindowFound(id) => state.on_window_found(id),
            Message::Screenshot { kind, image } => state.on_screenshot(kind, image),
            Message::InitialSize(size) => state.on_initial_size(size),
            Message::NarrowSize(size) => state.on_narrow_size(size),
            Message::RestoredSize(size) => state.on_restored_size(size),
            Message::Focus { probe, focused } => state.on_focus_result(probe, focused),
        }
    }

    fn write_timeline(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.timeline)
            .map_err(|error| format!("无法序列化时间线：{error}"))?;
        fs::write(self.guard.evidence_dir.join("timeline.json"), bytes)
            .map_err(|error| format!("无法写入时间线：{error}"))
    }

    fn fail(&mut self, error: impl Into<String>) -> ! {
        let error = error.into();
        eprintln!("iced preview 失败：{error}");
        self.timeline.completed = false;
        self.timeline.error = Some(error);
        self.timeline.finished_unix_ms = Some(epoch_ms());
        let _ = self.write_timeline();
        let _ = std::io::stdout().flush();
        let _ = std::io::stderr().flush();
        std::process::exit(3);
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.stage_ticks = 0;
        self.stable_ticks = 0;
    }

    fn mark_check(&mut self, name: &str) -> Result<(), String> {
        if !self.timeline.checks.iter().any(|entry| entry == name) {
            self.timeline.checks.push(name.to_owned());
            self.write_timeline()?;
        }
        Ok(())
    }

    fn dispatch(&mut self, message: desktop::Msg) -> Task<Message> {
        desktop::update(&mut self.app, message).map(Message::Desktop)
    }

    fn probe_focus(&self, probe: FocusProbe) -> Task<Message> {
        operation::is_focused(WidgetId::new(COMPOSER_ID))
            .map(move |focused| Message::Focus { probe, focused })
    }

    fn on_focus_result(&mut self, probe: FocusProbe, focused: bool) -> Task<Message> {
        if !focused {
            self.fail(format!("真实 iced 编辑器在新帧中失去焦点：{probe:?}"));
        }
        let result = match probe {
            FocusProbe::InitialView => require(
                self.stage == Stage::ProbeInitialFocus,
                format!("初始焦点探测到达意外阶段：{:?}", self.stage),
            )
            .and_then(|()| self.mark_check("initial_view_composer_focused"))
            .and_then(|()| self.request_screenshot(ShotKind::Initial)),
            FocusProbe::EditSelectionBeforeReflow => {
                let verified = self.verify_quote_draft_state().and_then(|()| {
                    self.mark_check("edit_selection_composer_focused_before_reflow")
                });
                match verified {
                    Ok(()) => Ok(Task::none()),
                    Err(error) => Err(error),
                }
            }
            FocusProbe::AfterReflow => require(
                self.stage == Stage::ProbeUpdatedFocus,
                format!("重排后焦点探测到达意外阶段：{:?}", self.stage),
            )
            .and_then(|()| self.verify_quote_draft_state())
            .and_then(|()| self.mark_check("reflow_composer_focused_after_model_update"))
            .and_then(|()| self.request_screenshot(ShotKind::Updated)),
        };
        result.unwrap_or_else(|error| self.fail(error))
    }

    fn type_text(&mut self, text: &str) -> Task<Message> {
        let mut tasks = Vec::with_capacity(text.chars().count());
        for character in text.chars() {
            let action = EditorAction::Edit(Edit::Insert(character));
            tasks.push(self.dispatch(desktop::Msg::Edit(action)));
        }
        Task::batch(tasks)
    }

    fn checked_send(&mut self) -> Result<Task<Message>, String> {
        let current =
            SafetyGuard::verify().map_err(|error| format!("发送前安全检查失败：{error}"))?;
        if current != self.guard {
            return Err("发送前检查发现隔离环境发生变化".to_owned());
        }
        if !self.app.can_send {
            return Err("当前界面不允许发送".to_owned());
        }
        Ok(self.dispatch(desktop::Msg::Send))
    }

    fn on_window_found(&mut self, id: Option<window::Id>) -> Task<Message> {
        let Some(id) = id else {
            if self.stage == Stage::WaitWindow {
                self.stage_ticks = 0;
                return window::latest().map(Message::WindowFound);
            }
            return Task::none();
        };
        if self.window_id.is_none() {
            self.window_id = Some(id);
            self.timeline.window_ready_unix_ms = Some(epoch_ms());
            if let Err(error) = self.write_timeline() {
                self.fail(error);
            }
            println!("window ready at {}", epoch_ms());
        }
        if self.stage == Stage::WaitWindow {
            self.enter(Stage::AwaitInitialSize);
            return window::size(id).map(Message::InitialSize);
        }
        Task::none()
    }

    fn on_initial_size(&mut self, size: Size) -> Task<Message> {
        if self.stage != Stage::AwaitInitialSize {
            return Task::none();
        }
        if self.timeline.startup_window_size.is_none() {
            self.timeline.startup_window_size = Some(WindowSizeRecord {
                width: size.width,
                height: size.height,
            });
            if let Err(error) = self.write_timeline() {
                self.fail(error);
            }
        }
        if size_is(size, WIDE_SIZE) {
            self.size_retries = 0;
            self.enter(Stage::WaitEmpty);
            return Task::none();
        }
        let Some(id) = self.window_id else {
            self.fail("窗口 ID 丢失");
        };
        if self.size_retries >= 3 {
            self.fail(format!(
                "宽窗尺寸未达到 1068x624 逻辑像素，实际为 {}x{}",
                size.width, size.height
            ));
        }
        self.size_retries += 1;
        self.enter(Stage::SettlingInitialResize);
        window::resize::<Message>(id, WIDE_SIZE)
    }

    fn on_narrow_size(&mut self, size: Size) -> Task<Message> {
        if self.stage != Stage::AwaitNarrowSize {
            return Task::none();
        }
        if size_is(size, NARROW_SIZE) {
            self.size_retries = 0;
            self.enter(Stage::SettleNarrow);
            println!("narrow size confirmed {}x{}", size.width, size.height);
            return Task::none();
        }
        let Some(id) = self.window_id else {
            self.fail("窗口 ID 丢失");
        };
        if self.size_retries >= 3 {
            self.fail(format!(
                "窄窗尺寸未达到 540x760 逻辑像素，实际为 {}x{}",
                size.width, size.height
            ));
        }
        self.size_retries += 1;
        self.enter(Stage::ResizeNarrow);
        window::resize::<Message>(id, NARROW_SIZE)
    }

    fn on_restored_size(&mut self, size: Size) -> Task<Message> {
        if self.stage != Stage::AwaitRestoredSize {
            return Task::none();
        }
        if size_is(size, WIDE_SIZE) {
            self.size_retries = 0;
            self.enter(Stage::SettleWide);
            println!("wide size restored {}x{}", size.width, size.height);
            return Task::none();
        }
        let Some(id) = self.window_id else {
            self.fail("窗口 ID 丢失");
        };
        if self.size_retries >= 3 {
            self.fail(format!(
                "恢复宽窗尺寸失败，实际为 {}x{}",
                size.width, size.height
            ));
        }
        self.size_retries += 1;
        self.enter(Stage::ResizeWide);
        window::resize::<Message>(id, WIDE_SIZE)
    }

    fn request_screenshot(&mut self, kind: ShotKind) -> Result<Task<Message>, String> {
        let Some(id) = self.window_id else {
            return Err("窗口尚未就绪，无法截图".to_owned());
        };
        self.enter(Stage::WaitScreenshot(kind));
        Ok(window::screenshot(id).map(move |image| Message::Screenshot { kind, image }))
    }

    fn on_screenshot(&mut self, kind: ShotKind, image: window::Screenshot) -> Task<Message> {
        if self.stage != Stage::WaitScreenshot(kind) {
            self.fail(format!("收到意外截图 {kind:?}，当前阶段 {:?}", self.stage));
        }
        let file_name = kind.file_name();
        let path = self.guard.evidence_dir.join(file_name);
        if let Err(error) = save_png(&path, &image) {
            self.fail(error);
        }
        if !image.scale_factor.is_finite() || image.scale_factor <= 0.0 {
            self.fail(format!("截图缩放因子无效：{}", image.scale_factor));
        }
        if kind == ShotKind::Scaled && (image.scale_factor - PREVIEW_SCALE_FACTOR).abs() > 0.01 {
            self.fail(format!(
                "1.5x 证据截图实际缩放因子为 {}，期望 {PREVIEW_SCALE_FACTOR}",
                image.scale_factor
            ));
        }
        let saved_unix_ms = epoch_ms();
        let record = ScreenshotRecord {
            file: file_name.to_owned(),
            saved_unix_ms,
            physical_width: image.size.width,
            physical_height: image.size.height,
            scale_factor: image.scale_factor,
            logical_width: image.size.width as f32 / image.scale_factor,
            logical_height: image.size.height as f32 / image.scale_factor,
        };
        println!(
            "screenshot {file_name} {}x{} physical, {:.1}x{:.1} logical, at {saved_unix_ms}",
            record.physical_width,
            record.physical_height,
            record.logical_width,
            record.logical_height
        );
        self.timeline
            .screenshots
            .insert(file_name.to_owned(), record);
        if let Err(error) = self.write_timeline() {
            self.fail(error);
        }
        match kind.idle_kind() {
            Some(idle_kind) => {
                self.enter(Stage::Idle(idle_kind));
                self.active_idle =
                    Some((idle_kind.name().to_owned(), saved_unix_ms, Instant::now()));
                Task::none()
            }
            None => self.finish_scaled(),
        }
    }

    fn finish_idle(&mut self) -> Result<(), String> {
        let Some((name, start_unix_ms, _)) = self.active_idle.take() else {
            return Err("空闲计时起点缺失".to_owned());
        };
        let end_unix_ms = epoch_ms();
        self.timeline.idle_windows.push(IdleWindow {
            name,
            start_unix_ms,
            end_unix_ms,
        });
        self.write_timeline()
    }

    fn on_tick(&mut self) -> Task<Message> {
        if self.started_at.elapsed() > MAX_RUNTIME {
            let transcript_tail: String = self
                .app
                .transcript
                .chars()
                .rev()
                .take(800)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            self.fail(format!(
                "预览脚本超时，停在阶段 {:?}；status={:?} notice={:?} busy={} reconnect={} can_send={} transcript_tail={:?}",
                self.stage,
                self.app.status,
                self.app.notice,
                self.app.busy,
                self.app.reconnect,
                self.app.can_send,
                transcript_tail,
            ));
        }
        self.stage_ticks = self.stage_ticks.saturating_add(1);
        let stage = self.stage;
        let result = match stage {
            Stage::WaitWindow => {
                if self.window_id.is_none() && self.stage_ticks.is_multiple_of(5) {
                    Ok(window::latest().map(Message::WindowFound))
                } else {
                    Ok(Task::none())
                }
            }
            Stage::AwaitInitialSize
            | Stage::WaitScreenshot(_)
            | Stage::AwaitNarrowSize
            | Stage::AwaitRestoredSize
            | Stage::ProbeInitialFocus
            | Stage::ProbeUpdatedFocus
            | Stage::Done => Ok(Task::none()),
            Stage::SettlingInitialResize => {
                if self.stage_ticks < 7 {
                    Ok(Task::none())
                } else {
                    let Some(id) = self.window_id else {
                        self.fail("窗口 ID 丢失");
                    };
                    self.enter(Stage::AwaitInitialSize);
                    Ok(window::size(id).map(Message::InitialSize))
                }
            }
            Stage::WaitEmpty => self.check_empty_stage(),
            Stage::WaitInitial => self.check_initial_stage(),
            Stage::WaitUpdated => self.check_updated_stage(),
            Stage::Idle(kind) => self.run_idle_stage(kind),
            Stage::ResizeNarrow => {
                if self.stage_ticks < 7 {
                    Ok(Task::none())
                } else {
                    let Some(id) = self.window_id else {
                        self.fail("窗口 ID 丢失");
                    };
                    self.enter(Stage::AwaitNarrowSize);
                    Ok(window::size(id).map(Message::NarrowSize))
                }
            }
            Stage::SettleNarrow => self.check_narrow_stage(),
            Stage::ResizeWide => {
                if self.stage_ticks < 7 {
                    Ok(Task::none())
                } else {
                    let Some(id) = self.window_id else {
                        self.fail("窗口 ID 丢失");
                    };
                    self.enter(Stage::AwaitRestoredSize);
                    Ok(window::size(id).map(Message::RestoredSize))
                }
            }
            Stage::SettleWide => self.check_restored_stage(),
            Stage::WaitInvalid => self.check_invalid_stage(),
        };
        result.unwrap_or_else(|error| self.fail(error))
    }

    fn check_empty_stage(&mut self) -> Result<Task<Message>, String> {
        if self.app.can_send && !self.app.busy && is_global_empty(&self.app) {
            self.stable_ticks += 1;
            if self.stable_ticks >= STABLE_TICKS {
                self.mark_check("global_empty_view")?;
                if self.guard.mode == PreviewMode::Scaled {
                    return self.request_screenshot(ShotKind::Scaled);
                }
                return self.request_screenshot(ShotKind::Empty);
            }
        } else {
            self.stable_ticks = 0;
        }
        Ok(Task::none())
    }

    fn check_initial_stage(&mut self) -> Result<Task<Message>, String> {
        if initial_ready(&self.app) {
            self.stable_ticks += 1;
            if self.stable_ticks >= STABLE_TICKS {
                self.mark_check("initial_view_with_independent_proposal")?;
                self.enter(Stage::ProbeInitialFocus);
                return Ok(self.probe_focus(FocusProbe::InitialView));
            }
        } else {
            self.stable_ticks = 0;
        }
        Ok(Task::none())
    }

    fn check_updated_stage(&mut self) -> Result<Task<Message>, String> {
        if updated_ready(&self.app) {
            self.stable_ticks += 1;
            if self.stable_ticks >= STABLE_TICKS {
                self.verify_quote_draft_state()?;
                self.updated_view = Some(self.app.view.clone());
                self.mark_check("reflow_kept_scope_quote_draft_and_selection")?;
                self.enter(Stage::ProbeUpdatedFocus);
                return Ok(self.probe_focus(FocusProbe::AfterReflow));
            }
        } else {
            self.stable_ticks = 0;
        }
        Ok(Task::none())
    }

    fn run_idle_stage(&mut self, kind: IdleKind) -> Result<Task<Message>, String> {
        if let Some((_, _, started_at)) = self.active_idle.as_ref()
            && started_at.elapsed() < IDLE_DURATION
        {
            return Ok(Task::none());
        }
        self.finish_idle()?;
        match kind {
            IdleKind::Empty => self.submit_first(),
            IdleKind::Initial => self.switch_drafts_and_send(),
            IdleKind::Updated => self.start_narrow_resize(),
            IdleKind::Narrow => self.start_wide_resize(),
            IdleKind::Invalid => self.finish_success(),
        }
    }

    fn submit_first(&mut self) -> Result<Task<Message>, String> {
        if !self.app.can_send || self.app.busy {
            return Err("全局初始状态尚不可发送".to_owned());
        }
        let mut tasks = vec![self.type_text(FIRST_PROMPT)];
        if self.app.editor.text() != FIRST_PROMPT {
            return Err(format!(
                "首句输入未写入真实编辑器：{:?}",
                self.app.editor.text()
            ));
        }
        tasks.push(self.checked_send()?);
        if !self.app.editor.is_empty() {
            return Err("首句提交后真实编辑器未清空".to_owned());
        }
        self.mark_check("first_prompt_submitted_as_global")?;
        self.enter(Stage::WaitInitial);
        Ok(Task::batch(tasks))
    }

    fn switch_drafts_and_send(&mut self) -> Result<Task<Message>, String> {
        let mut tasks = Vec::new();

        tasks.push(self.dispatch(desktop::Msg::Scope(PROJECT_SCOPE.to_owned())));
        require(
            self.app.scope == PROJECT_SCOPE && self.app.editor.is_empty(),
            "切换到 BLTINC 后未进入空项目草稿",
        )?;
        tasks.push(self.type_text(PROJECT_DRAFT));
        require(
            self.app.editor.text() == PROJECT_DRAFT,
            "项目草稿未写入真实编辑器",
        )?;

        tasks.push(self.dispatch(desktop::Msg::Scope(GLOBAL_SCOPE.to_owned())));
        require(
            self.app.scope.is_empty() && self.app.editor.is_empty(),
            "切回全局后未恢复空全局草稿",
        )?;
        tasks.push(self.type_text(GLOBAL_DRAFT));
        require(
            self.app.editor.text() == GLOBAL_DRAFT,
            "全局草稿未写入真实编辑器",
        )?;

        tasks.push(self.dispatch(desktop::Msg::Scope(PROJECT_SCOPE.to_owned())));
        require(
            self.app.scope == PROJECT_SCOPE && self.app.editor.text() == PROJECT_DRAFT,
            "返回 BLTINC 后未恢复项目草稿",
        )?;
        tasks.push(self.dispatch(desktop::Msg::Scope(GLOBAL_SCOPE.to_owned())));
        require(
            self.app.scope.is_empty() && self.app.editor.text() == GLOBAL_DRAFT,
            "再次返回全局后未恢复全局草稿",
        )?;
        self.mark_check("scope_draft_roundtrip")?;

        tasks.push(self.dispatch(desktop::Msg::Quote {
            workspace: PROJECT_SCOPE.to_owned(),
            id: "build".to_owned(),
            label: EXPECTED_ANCHOR_LABEL.to_owned(),
        }));
        require(
            self.app.scope == PROJECT_SCOPE
                && self.app.quote == EXPECTED_ANCHOR_LABEL
                && self.app.editor.is_empty(),
            "选择引用后 scope、quote 或独立引用草稿不符",
        )?;

        tasks.push(self.type_text(SECOND_BODY));
        require(
            self.app.editor.text() == SECOND_BODY,
            "第二句正文未写入引用草稿",
        )?;
        tasks.push(self.checked_send()?);
        require(
            self.app.scope == PROJECT_SCOPE
                && self.app.quote == EXPECTED_ANCHOR_LABEL
                && self.app.editor.is_empty(),
            "发送第二句后引用上下文或清空状态不符",
        )?;
        self.mark_check("second_prompt_submitted_under_quote")?;

        tasks.push(self.type_text(THIRD_BODY));
        require(
            self.app.editor.text() == THIRD_BODY,
            "第二句发送后未能立刻写入第三句",
        )?;
        for action in [
            EditorAction::Move(Motion::DocumentStart),
            EditorAction::Move(Motion::Right),
            EditorAction::Select(Motion::Right),
            EditorAction::Select(Motion::Right),
        ] {
            tasks.push(self.dispatch(desktop::Msg::Edit(action)));
        }
        require(
            self.app.editor.text() == THIRD_BODY,
            "设置选区时改动了第三句正文",
        )?;
        require(
            self.app.editor.selection().as_deref() == Some(SELECTION_NEEDLE),
            format!(
                "第三句选区应为 {SELECTION_NEEDLE:?}，实际为 {:?}",
                self.app.editor.selection()
            ),
        )?;
        self.mark_check("third_prompt_draft_and_selection_ready")?;
        tasks.push(self.probe_focus(FocusProbe::EditSelectionBeforeReflow));
        self.enter(Stage::WaitUpdated);
        Ok(Task::batch(tasks))
    }

    fn verify_quote_draft_state(&self) -> Result<(), String> {
        require(
            self.app.scope == PROJECT_SCOPE
                && self.app.quote == EXPECTED_ANCHOR_LABEL
                && self.app.editor.text() == THIRD_BODY
                && self.app.editor.selection().as_deref() == Some(SELECTION_NEEDLE),
            format!(
                "重排后引用草稿状态不符：scope={:?} quote={:?} text={:?} selection={:?}",
                self.app.scope,
                self.app.quote,
                self.app.editor.text(),
                self.app.editor.selection()
            ),
        )
    }

    fn start_narrow_resize(&mut self) -> Result<Task<Message>, String> {
        let Some(id) = self.window_id else {
            return Err("窗口 ID 丢失，无法缩窄".to_owned());
        };
        self.size_retries = 0;
        self.enter(Stage::ResizeNarrow);
        Ok(window::resize::<Message>(id, NARROW_SIZE))
    }

    fn check_narrow_stage(&mut self) -> Result<Task<Message>, String> {
        if self.stage_ticks < STABLE_TICKS {
            return Ok(Task::none());
        }
        self.verify_quote_draft_state()?;
        let snapshot = self
            .updated_view
            .as_ref()
            .ok_or_else(|| "缺少重排后的有效视图快照".to_owned())?;
        require(self.app.view == *snapshot, "窄窗重排改变了最后有效视图数据")?;
        self.mark_check("narrow_540x760_layout")?;
        self.request_screenshot(ShotKind::Narrow)
    }

    fn start_wide_resize(&mut self) -> Result<Task<Message>, String> {
        let Some(id) = self.window_id else {
            return Err("窗口 ID 丢失，无法恢复宽窗".to_owned());
        };
        self.size_retries = 0;
        self.enter(Stage::ResizeWide);
        Ok(window::resize::<Message>(id, WIDE_SIZE))
    }

    fn check_restored_stage(&mut self) -> Result<Task<Message>, String> {
        if self.stage_ticks < STABLE_TICKS {
            return Ok(Task::none());
        }
        self.verify_quote_draft_state()?;
        let snapshot = self
            .updated_view
            .as_ref()
            .ok_or_else(|| "缺少重排后的有效视图快照".to_owned())?;
        require(self.app.view == *snapshot, "恢复宽窗后视图偏离最后有效帧")?;
        let send_task = self.checked_send()?;
        require(self.app.editor.is_empty(), "第三句提交后真实编辑器未清空")?;
        self.mark_check("third_prompt_submitted_under_quote")?;
        self.enter(Stage::WaitInvalid);
        Ok(send_task)
    }

    fn check_invalid_stage(&mut self) -> Result<Task<Message>, String> {
        let snapshot = self
            .updated_view
            .as_ref()
            .ok_or_else(|| "缺少重排后的有效视图快照".to_owned())?;
        if !self.app.busy
            && self.app.notice.contains(REPLY_AFTER_INVALID)
            && self.app.view == *snapshot
        {
            self.stable_ticks += 1;
            if self.stable_ticks >= STABLE_TICKS {
                self.mark_check("invalid_duplicate_frame_kept_last_valid_view")?;
                return self.request_screenshot(ShotKind::Invalid);
            }
        } else {
            self.stable_ticks = 0;
        }
        Ok(Task::none())
    }

    fn finish_success(&mut self) -> Result<Task<Message>, String> {
        self.timeline.completed = true;
        self.timeline.finished_unix_ms = Some(epoch_ms());
        self.write_timeline()?;
        println!(
            "iced preview completed run_id={} checks={}",
            self.guard.run_id,
            self.timeline.checks.join(",")
        );
        let _ = std::io::stdout().flush();
        self.enter(Stage::Done);
        Ok(iced::exit())
    }

    fn finish_scaled(&mut self) -> Task<Message> {
        if let Err(error) = self.mark_check("scaled_1_5x_window") {
            self.fail(error);
        }
        self.timeline.completed = true;
        self.timeline.finished_unix_ms = Some(epoch_ms());
        if let Err(error) = self.write_timeline() {
            self.fail(error);
        }
        println!(
            "iced preview completed run_id={} mode={} checks={}",
            self.guard.run_id,
            self.guard.mode.timeline_name(),
            self.timeline.checks.join(",")
        );
        let _ = std::io::stdout().flush();
        self.enter(Stage::Done);
        iced::exit()
    }
}

fn require(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn size_is(actual: Size, expected: Size) -> bool {
    (actual.width - expected.width).abs() <= 2.0 && (actual.height - expected.height).abs() <= 2.0
}

fn collect_items<'a>(nodes: &'a [Node], items: &mut Vec<&'a Item>) {
    for node in nodes {
        match node {
            Node::Text { .. } => {}
            Node::Columns { children, .. } => collect_items(children, items),
            Node::Section { entries, .. } => items.extend(entries.iter()),
        }
    }
}

fn collect_sections<'a>(nodes: &'a [Node], sections: &mut Vec<&'a Node>) {
    for node in nodes {
        match node {
            Node::Text { .. } => {}
            Node::Columns { children, .. } => collect_sections(children, sections),
            Node::Section { .. } => sections.push(node),
        }
    }
}

fn is_global_empty(app: &desktop::App) -> bool {
    if !app.scope.is_empty()
        || !app.editor.is_empty()
        || app.history
        || app.scopes != vec![GLOBAL_SCOPE.to_owned()]
    {
        return false;
    }
    let mut items = Vec::new();
    collect_items(&app.view.nodes, &mut items);
    items.is_empty()
}

fn initial_ready(app: &desktop::App) -> bool {
    if app.busy || app.view.position != "end" || !app.notice.contains(REPLY_AFTER_INITIAL) {
        return false;
    }
    if !app.scopes.iter().any(|scope| scope == GLOBAL_SCOPE)
        || !app.scopes.iter().any(|scope| scope == PROJECT_SCOPE)
        || !app.scopes.iter().any(|scope| scope == "Relay")
    {
        return false;
    }
    let mut items = Vec::new();
    collect_items(&app.view.nodes, &mut items);
    let has_build = items.iter().any(|item| {
        item.workspace == PROJECT_SCOPE
            && item.id == "build"
            && item.title == "核对日常版更新"
            && item.suggestion == "先用你平时的入口复测。"
    });
    let has_host_proposal = items
        .iter()
        .any(|item| item.proposal && item.id.starts_with("host:"));
    has_build && has_host_proposal
}

fn updated_ready(app: &desktop::App) -> bool {
    if app.busy || app.view.position != "start" || !app.notice.contains(REPLY_AFTER_UPDATED) {
        return false;
    }
    let mut sections = Vec::new();
    collect_sections(&app.view.nodes, &mut sections);
    let all_dense = !sections.is_empty()
        && sections
            .iter()
            .all(|node| matches!(node, Node::Section { dense: true, .. }));
    if !all_dense {
        return false;
    }
    let mut items = Vec::new();
    collect_items(&app.view.nodes, &mut items);
    let has_build_and_focus = items
        .iter()
        .any(|item| item.workspace == PROJECT_SCOPE && item.id == "build" && item.active)
        && items
            .iter()
            .any(|item| item.workspace == "Relay" && item.id == "focus" && item.active);
    let has_host_proposal = items
        .iter()
        .any(|item| item.proposal && item.id.starts_with("host:"));
    has_build_and_focus && has_host_proposal
}

fn save_png(path: &Path, image: &window::Screenshot) -> Result<(), String> {
    let width = image.size.width;
    let height = image.size.height;
    if width == 0 || height == 0 {
        return Err(format!("截图尺寸无效：{width}x{height}"));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "截图像素数量溢出".to_owned())?;
    let pixels: &[u8] = image.rgba.as_ref();
    if pixels.len() != expected {
        return Err(format!(
            "截图 RGBA 长度不符：期望 {expected}，实际 {}",
            pixels.len()
        ));
    }
    let file = File::create(path).map_err(|error| format!("无法创建截图 {path:?}：{error}"))?;
    let mut encoder = png::Encoder::new(file, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("无法写入 PNG 头：{error}"))?;
    writer
        .write_image_data(pixels)
        .map_err(|error| format!("无法写入 PNG 像素：{error}"))?;
    writer
        .finish()
        .map_err(|error| format!("无法完成 PNG：{error}"))
}

fn preview_scale_factor(_state: &Preview) -> f32 {
    PREVIEW_SCALE_FACTOR
}

fn main() -> iced::Result {
    let mode = PreviewMode::from_env().unwrap_or_else(|error| die(error));
    if mode == PreviewMode::Scaled {
        iced::application::<Preview, Message, Theme, iced::Renderer>(
            Preview::boot,
            Preview::update,
            Preview::view,
        )
        .title("Relay")
        .theme(Preview::theme)
        .subscription(Preview::subscription)
        .scale_factor(preview_scale_factor)
        .default_font(Font::with_name(FORMAL_FONT))
        .window(window::Settings {
            size: FORMAL_WINDOW_SIZE,
            min_size: Some(FORMAL_MIN_SIZE),
            decorations: false,
            ..window::Settings::default()
        })
        .centered()
        .run()
    } else {
        iced::application::<Preview, Message, Theme, iced::Renderer>(
            Preview::boot,
            Preview::update,
            Preview::view,
        )
        .title("Relay")
        .theme(Preview::theme)
        .subscription(Preview::subscription)
        .default_font(Font::with_name(FORMAL_FONT))
        .window(window::Settings {
            size: FORMAL_WINDOW_SIZE,
            min_size: Some(FORMAL_MIN_SIZE),
            decorations: false,
            ..window::Settings::default()
        })
        .centered()
        .run()
    }
}
