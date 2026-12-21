use crate::manager::{Manager, View as ManagerView};
use crate::presentation::{Item, Node, View as PresentationView};
use crate::settings::{self, LoadState, SettingsPaths};
use iced::widget::{Id as WidgetId, operation, text_editor};
use iced::{Font, Size, Subscription, Task, Theme, window};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

const COMPOSER_ID: &str = "composer";
const ACTIVE_TICK_INTERVAL: Duration = Duration::from_millis(60);
const IDLE_TICK_INTERVAL: Duration = Duration::from_secs(1);
const INITIAL_WINDOW_WIDTH: f64 = 1068.0;
const INITIAL_WINDOW_HEIGHT: f64 = 624.0;
const MIN_WINDOW_WIDTH: f64 = 480.0;
const MIN_WINDOW_HEIGHT: f64 = 420.0;
const WORK_AREA_MARGIN: f64 = 32.0;
const GLOBAL_SCOPE: &str = "全局";
const CONTEXT_PREFIX: &str = "[讨论上下文，仅定位，不代表同意执行]";
const REMOVED_QUOTE_SUFFIX: &str = "（原引用已不在当前视图）";

type ExternalOpener = dyn Fn(&str, &str, &str) -> Result<(), String>;

#[derive(Debug, Clone)]
pub(crate) enum Msg {
    Edit(text_editor::Action),
    Composition(bool),
    ComposerFocused(bool),
    CheckComposerFocus,
    Scope(String),
    Quote {
        workspace: String,
        id: String,
        label: String,
    },
    ClearQuote,
    External {
        workspace: String,
        item: String,
        id: String,
        label: String,
    },
    History,
    CopyHistory,
    Send,
    Stop,
    Reconnect,
    Allow,
    Cancel,
    Minimize,
    Maximize,
    Close,
    Drag,
    Tick,
    SubmitShortcut,
    Escape,
    CycleFocus {
        backwards: bool,
    },
    SystemTheme(iced::theme::Mode),
    WindowReady(Option<window::Id>),
    WorkspaceEdited(String),
    CreateWorkspace,
    ContinueSetup,
}

pub(crate) struct App {
    pub(crate) onboarding: Option<Onboarding>,
    pub(crate) view: PresentationView,
    pub(crate) status: String,
    pub(crate) notice: String,
    pub(crate) history: bool,
    pub(crate) transcript: String,
    pub(crate) busy: bool,
    pub(crate) reconnect: bool,
    pub(crate) wake: String,
    pub(crate) can_allow: bool,
    pub(crate) can_send: bool,
    pub(crate) scope: String,
    pub(crate) quote: String,
    pub(crate) dark: bool,
    pub(crate) scopes: Vec<String>,
    pub(crate) editor: text_editor::Content,
    pub(crate) composer_focused: bool,
    backend: Option<Box<dyn ManagerBackend>>,
    raw_presentation: PresentationView,
    proposals: Vec<Item>,
    manager_notice: String,
    quote_anchor: Option<Anchor>,
    drafts: HashMap<ContextKey, text_editor::Content>,
    theme_override: Option<bool>,
    external_opener: Box<ExternalOpener>,
    window_id: Option<window::Id>,
    can_cancel: bool,
    ime_composing: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Onboarding {
    pub(crate) path: String,
    pub(crate) error: String,
    pub(crate) notice: String,
    settings_paths: Result<SettingsPaths, String>,
    theme_override: Option<bool>,
}

impl Onboarding {
    fn new(message: String, theme_override: Option<bool>) -> Self {
        let settings_paths = SettingsPaths::from_environment();
        let path = settings::default_workspace_path(
            std::env::var_os("USERPROFILE"),
            std::env::var_os("HOME"),
        )
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
        Self {
            path,
            error: message,
            notice: String::new(),
            settings_paths,
            theme_override,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Anchor {
    workspace: String,
    id: String,
    label: String,
}

#[derive(Clone, Debug, Default, Eq, Hash, PartialEq)]
struct ContextKey {
    workspace: String,
    id: String,
    label: String,
}

impl Anchor {
    fn key(&self) -> ContextKey {
        ContextKey {
            workspace: self.workspace.clone(),
            id: self.id.clone(),
            label: self.label.clone(),
        }
    }
}

impl ContextKey {
    fn scope(workspace: &str) -> Self {
        Self {
            workspace: workspace.to_owned(),
            id: String::new(),
            label: String::new(),
        }
    }
}

trait ManagerBackend {
    fn tick(&mut self) -> bool;
    fn submit(&mut self, text: &str) -> bool;
    fn stop(&mut self);
    fn reconnect(&mut self);
    fn allow_wake(&mut self);
    fn cancel_wake(&mut self);
    fn view(&self) -> ManagerView;
    fn presentation(&self) -> &PresentationView;
    fn proposals(&self) -> Vec<Item>;
}

impl ManagerBackend for Manager {
    fn tick(&mut self) -> bool {
        Manager::tick(self)
    }

    fn submit(&mut self, text: &str) -> bool {
        Manager::submit(self, text)
    }

    fn stop(&mut self) {
        Manager::stop(self);
    }

    fn reconnect(&mut self) {
        Manager::reconnect(self);
    }

    fn allow_wake(&mut self) {
        Manager::allow_wake(self);
    }

    fn cancel_wake(&mut self) {
        Manager::cancel_wake(self);
    }

    fn view(&self) -> ManagerView {
        Manager::view(self)
    }

    fn presentation(&self) -> &PresentationView {
        Manager::presentation(self)
    }

    fn proposals(&self) -> Vec<Item> {
        Manager::proposals(self)
    }
}

pub(crate) fn boot() -> (App, Task<Msg>) {
    let theme_override = theme_override();
    if let Some(preview_workspace) = std::env::var_os("RELAY_WORKSPACE") {
        let workspace =
            match settings::validate_workspace(PathBuf::from(preview_workspace).as_path()) {
                Ok(workspace) => workspace,
                Err(error) => return boot_setup(error, theme_override),
            };
        return match Manager::with_workspace(workspace) {
            Ok(manager) => boot_with(manager),
            Err(error) => boot_setup(error, theme_override),
        };
    }
    let settings_paths = match SettingsPaths::from_environment() {
        Ok(paths) => paths,
        Err(error) => return boot_setup(error, theme_override),
    };
    match settings::load(&settings_paths) {
        LoadState::Ready(settings) => match Manager::with_workspace(settings.workspace_path) {
            Ok(manager) => boot_with(manager),
            Err(error) => {
                let _ = settings::invalidate(&settings_paths);
                boot_setup(format!("工作区设置已失效：{error}"), theme_override)
            }
        },
        LoadState::NeedsSetup(message) => boot_setup(message, theme_override),
    }
}

pub(crate) fn boot_with(manager: Manager) -> (App, Task<Msg>) {
    let app = App::from_backend(Box::new(manager), theme_override());
    (app, startup_tasks())
}

fn boot_setup(message: String, theme_override: Option<bool>) -> (App, Task<Msg>) {
    let onboarding = Onboarding::new(message, theme_override);
    let dark = resolve_initial_dark(theme_override, system_dark_theme());
    let app = App::with_onboarding(onboarding, dark);
    (app, startup_tasks())
}

fn startup_tasks() -> Task<Msg> {
    Task::batch([
        operation::focus::<Msg>(WidgetId::new(COMPOSER_ID)).chain(check_composer_focus()),
        window::latest().map(Msg::WindowReady),
        iced::system::theme().map(Msg::SystemTheme),
    ])
}

pub(crate) fn run() -> iced::Result {
    iced::application(boot, update, crate::widgets::view)
        .title("Relay")
        .theme(theme)
        .subscription(subscription)
        .default_font(Font::with_name("Microsoft YaHei UI"))
        .window(window_settings())
        .centered()
        .run()
}

fn window_settings() -> window::Settings {
    #[cfg(target_os = "windows")]
    let platform_specific = window::settings::PlatformSpecific {
        undecorated_shadow: true,
        ..window::settings::PlatformSpecific::default()
    };
    #[cfg(not(target_os = "windows"))]
    let platform_specific = window::settings::PlatformSpecific::default();

    window::Settings {
        size: initial_window_size(platform_work_area()),
        min_size: Some(Size::new(MIN_WINDOW_WIDTH as f32, MIN_WINDOW_HEIGHT as f32)),
        decorations: false,
        platform_specific,
        ..window::Settings::default()
    }
}

pub(crate) fn theme(app: &App) -> Theme {
    if app.dark { Theme::Dark } else { Theme::Light }
}

pub(crate) fn subscription(app: &App) -> Subscription<Msg> {
    let mut subscriptions = vec![iced::event::listen_with(shortcut_message)];
    if app.onboarding.is_none() {
        subscriptions.push(iced::time::every(tick_interval(app)).map(|_| Msg::Tick));
    }
    if app.theme_override.is_none() {
        subscriptions.push(iced::system::theme_changes().map(Msg::SystemTheme));
    }
    Subscription::batch(subscriptions)
}

fn tick_interval(app: &App) -> Duration {
    let connecting = app.status.contains("连接中") || app.status.contains("正在连接");
    if app.busy || !app.wake.is_empty() || connecting {
        ACTIVE_TICK_INTERVAL
    } else {
        IDLE_TICK_INTERVAL
    }
}

#[allow(
    clippy::manual_let_else,
    clippy::needless_pass_by_value,
    clippy::redundant_else,
    clippy::single_match_else,
    clippy::unnecessary_wraps
)]
pub(crate) fn update(app: &mut App, message: Msg) -> Task<Msg> {
    if app.ime_composing && blocks_composition(&message) {
        return Task::none();
    }

    match message {
        Msg::Edit(action) => {
            app.editor.perform(action);
            Task::none()
        }
        Msg::Composition(composing) => {
            app.ime_composing = composing;
            Task::none()
        }
        Msg::ComposerFocused(focused) => {
            app.composer_focused = focused;
            Task::none()
        }
        Msg::CheckComposerFocus => check_composer_focus(),
        Msg::Scope(scope) => {
            app.switch_scope(scope);
            focus_composer()
        }
        Msg::Quote {
            workspace,
            id,
            label,
        } => {
            app.select_quote(Anchor {
                workspace,
                id,
                label,
            });
            focus_composer()
        }
        Msg::ClearQuote => {
            app.clear_quote();
            focus_composer()
        }
        Msg::External {
            workspace,
            item,
            id,
            label,
        } => {
            app.locate_external(&workspace, &item, &id, &label);
            Task::none()
        }
        Msg::History => {
            app.history = !app.history;
            Task::none()
        }
        Msg::CopyHistory => iced::clipboard::write::<Msg>(app.transcript.clone()),
        Msg::Send => {
            app.submit();
            focus_composer()
        }
        Msg::Stop => {
            app.stop();
            Task::none()
        }
        Msg::Reconnect => {
            app.reconnect();
            Task::none()
        }
        Msg::Allow => {
            app.allow_wake();
            Task::none()
        }
        Msg::Cancel => {
            app.cancel_wake();
            Task::none()
        }
        Msg::Minimize => app.minimize(),
        Msg::Maximize => app.toggle_maximize(),
        Msg::Close => app.close(),
        Msg::Drag => app.drag(),
        Msg::Tick => {
            app.refresh_from_manager();
            Task::none()
        }
        Msg::SubmitShortcut => {
            app.submit();
            focus_composer()
        }
        Msg::Escape => {
            app.escape();
            focus_composer()
        }
        Msg::CycleFocus { backwards } => {
            let focus = if backwards {
                operation::focus_previous::<Msg>()
            } else {
                operation::focus_next::<Msg>()
            };
            focus.chain(check_composer_focus())
        }
        Msg::SystemTheme(mode) => {
            if app.theme_override.is_none() {
                match mode {
                    iced::theme::Mode::Dark => app.dark = true,
                    iced::theme::Mode::Light => app.dark = false,
                    iced::theme::Mode::None => {}
                }
            }
            Task::none()
        }
        Msg::WindowReady(id) => {
            if app.window_id.is_none() {
                app.window_id = id;
            }
            Task::none()
        }
        Msg::WorkspaceEdited(path) => {
            if let Some(onboarding) = app.onboarding.as_mut() {
                onboarding.path = path;
                onboarding.notice.clear();
            }
            Task::none()
        }
        Msg::CreateWorkspace => {
            let mut created_workspace = None;
            if let Some(onboarding) = app.onboarding.as_mut() {
                let path = PathBuf::from(onboarding.path.trim());
                match settings::create_workspace(&path) {
                    Ok(created) => {
                        onboarding.path = created.to_string_lossy().into_owned();
                        onboarding.error.clear();
                        onboarding.notice = "目录已创建，正在保存设置。".to_owned();
                        created_workspace = Some(created);
                    }
                    Err(error) => {
                        onboarding.error = error;
                        onboarding.notice.clear();
                    }
                }
            }
            match created_workspace {
                Some(workspace) => complete_setup(app, workspace),
                None => Task::none(),
            }
        }
        Msg::ContinueSetup => {
            let Some(workspace) = app
                .onboarding
                .as_ref()
                .map(|onboarding| PathBuf::from(onboarding.path.trim()))
            else {
                return Task::none();
            };
            complete_setup(app, workspace)
        }
    }
}

fn complete_setup(app: &mut App, workspace: PathBuf) -> Task<Msg> {
    let settings_paths = match app
        .onboarding
        .as_ref()
        .map(|onboarding| onboarding.settings_paths.clone())
    {
        Some(Ok(paths)) => paths,
        Some(Err(error)) => {
            if let Some(onboarding) = app.onboarding.as_mut() {
                onboarding.error = error;
            }
            return Task::none();
        }
        None => return Task::none(),
    };
    let settings = match settings::save(&settings_paths, &workspace) {
        Ok(settings) => settings,
        Err(error) => {
            if let Some(onboarding) = app.onboarding.as_mut() {
                onboarding.error = error;
            }
            return Task::none();
        }
    };
    let manager = match Manager::with_workspace(settings.workspace_path) {
        Ok(manager) => manager,
        Err(error) => {
            if let Some(onboarding) = app.onboarding.as_mut() {
                onboarding.error = format!("设置已保存，但无法启动 Manager：{error}");
            }
            return Task::none();
        }
    };
    let mut desktop = App::from_backend(Box::new(manager), app.theme_override);
    desktop.dark = app.dark;
    desktop.window_id = app.window_id;
    *app = desktop;
    focus_composer()
}

fn focus_composer() -> Task<Msg> {
    operation::focus::<Msg>(WidgetId::new(COMPOSER_ID)).chain(check_composer_focus())
}

fn check_composer_focus() -> Task<Msg> {
    operation::is_focused(WidgetId::new(COMPOSER_ID)).map(Msg::ComposerFocused)
}

fn shortcut_message(
    event: iced::Event,
    status: iced::event::Status,
    _window: window::Id,
) -> Option<Msg> {
    use iced::advanced::input_method;

    match event {
        iced::Event::InputMethod(event) => match event {
            input_method::Event::Preedit(text, _) => Some(Msg::Composition(!text.is_empty())),
            input_method::Event::Commit(_) | input_method::Event::Closed => {
                Some(Msg::Composition(false))
            }
            input_method::Event::Opened => None,
        },
        iced::Event::Mouse(
            iced::mouse::Event::ButtonPressed(_) | iced::mouse::Event::ButtonReleased(_),
        )
        | iced::Event::Touch(
            iced::touch::Event::FingerPressed { .. } | iced::touch::Event::FingerLifted { .. },
        ) => Some(Msg::CheckComposerFocus),
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        }) => {
            if repeat {
                return None;
            }
            let named = match key.as_ref() {
                iced::keyboard::Key::Named(named) => named,
                _ => return None,
            };
            named_shortcut(named, modifiers, status)
        }
        _ => None,
    }
}

fn named_shortcut(
    named: iced::keyboard::key::Named,
    modifiers: iced::keyboard::Modifiers,
    status: iced::event::Status,
) -> Option<Msg> {
    if status == iced::event::Status::Captured {
        return matches!(named, iced::keyboard::key::Named::Escape)
            .then_some(Msg::CheckComposerFocus);
    }

    match named {
        iced::keyboard::key::Named::Escape
            if !modifiers.control() && !modifiers.alt() && !modifiers.logo() =>
        {
            Some(Msg::Escape)
        }
        iced::keyboard::key::Named::Tab
            if !modifiers.control() && !modifiers.alt() && !modifiers.logo() =>
        {
            Some(Msg::CycleFocus {
                backwards: modifiers.shift(),
            })
        }
        _ => None,
    }
}

fn blocks_composition(message: &Msg) -> bool {
    matches!(
        message,
        Msg::Scope(_)
            | Msg::Quote { .. }
            | Msg::ClearQuote
            | Msg::Send
            | Msg::SubmitShortcut
            | Msg::Escape
            | Msg::CycleFocus { .. }
    )
}

impl App {
    fn with_onboarding(onboarding: Onboarding, dark: bool) -> Self {
        let theme_override = onboarding.theme_override;
        Self {
            onboarding: Some(onboarding),
            view: PresentationView::default(),
            status: String::new(),
            notice: String::new(),
            history: false,
            transcript: String::new(),
            busy: false,
            reconnect: false,
            wake: String::new(),
            can_allow: false,
            can_send: false,
            scope: String::new(),
            quote: String::new(),
            dark,
            scopes: vec![GLOBAL_SCOPE.to_owned()],
            editor: text_editor::Content::new(),
            composer_focused: false,
            backend: None,
            raw_presentation: PresentationView::default(),
            proposals: Vec::new(),
            manager_notice: String::new(),
            quote_anchor: None,
            drafts: HashMap::new(),
            theme_override,
            external_opener: Box::new(open_external_session),
            window_id: None,
            can_cancel: false,
            ime_composing: false,
        }
    }

    fn from_backend(backend: Box<dyn ManagerBackend>, theme_override: Option<bool>) -> Self {
        let onboarding = None;
        let raw_presentation = backend.presentation().clone();
        let proposals = backend.proposals();
        let manager_view = backend.view();
        let system_dark = if theme_override.is_none() {
            system_dark_theme()
        } else {
            false
        };
        let dark = resolve_initial_dark(theme_override, system_dark);
        let mut app = Self {
            onboarding,
            view: PresentationView::default(),
            status: String::new(),
            notice: String::new(),
            history: false,
            transcript: String::new(),
            busy: false,
            reconnect: false,
            wake: String::new(),
            can_allow: false,
            can_send: false,
            scope: String::new(),
            quote: String::new(),
            dark,
            scopes: vec![GLOBAL_SCOPE.to_owned()],
            editor: text_editor::Content::new(),
            composer_focused: false,
            backend: Some(backend),
            raw_presentation,
            proposals,
            manager_notice: String::new(),
            quote_anchor: None,
            drafts: HashMap::new(),
            theme_override,
            external_opener: Box::new(open_external_session),
            window_id: None,
            can_cancel: false,
            ime_composing: false,
        };
        app.rebuild_presentation();
        app.apply_manager_view(manager_view);
        app
    }

    fn refresh_from_manager(&mut self) -> bool {
        let presentation_changed;
        let mut presentation = None;
        let mut manager_update = None;
        let mut proposals_update = None;
        {
            let Some(backend) = self.backend.as_mut() else {
                return false;
            };
            let tick_changed = backend.tick();
            presentation_changed = backend.presentation() != &self.raw_presentation;
            if !tick_changed && !presentation_changed {
                return false;
            }
            if tick_changed {
                manager_update = Some(backend.view());
                proposals_update = Some(backend.proposals());
            }
            if presentation_changed {
                presentation = Some(backend.presentation().clone());
            }
        }
        let mut proposals_changed = false;
        if let Some(manager_view) = manager_update {
            let proposals = proposals_update.unwrap_or_default();
            proposals_changed = proposals != self.proposals;
            if proposals_changed {
                self.proposals = proposals;
            }
            self.apply_manager_view(manager_view);
        }
        if let Some(presentation) = presentation {
            self.raw_presentation = presentation;
        }
        if presentation_changed || proposals_changed {
            self.rebuild_presentation();
        }
        true
    }

    fn sync_force(&mut self) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        let manager_view = backend.view();
        let proposals = backend.proposals();
        self.raw_presentation = backend.presentation().clone();
        self.proposals = proposals;
        self.rebuild_presentation();
        self.apply_manager_view(manager_view);
    }

    fn rebuild_presentation(&mut self) {
        self.view = merge_presentation(self.raw_presentation.clone(), self.proposals.clone());
        self.refresh_scopes();
        self.refresh_quote_display();
    }

    fn apply_manager_view(&mut self, view: ManagerView) {
        let manager_notice = derive_notice(&view);
        self.status = short_text(&compact_status(&view.status), 120);
        self.notice = manager_notice.clone();
        self.manager_notice = manager_notice;
        self.transcript = normalize_lf(&view.history);
        self.busy = view.busy;
        self.reconnect = view.disconnected;
        self.wake = if view.wake.starts_with("未预约唤醒") {
            String::new()
        } else {
            normalize_lf(view.wake.trim())
        };
        self.can_allow = view.can_allow;
        self.can_send = view.ready;
        self.can_cancel = view.can_cancel;
    }

    fn refresh_scopes(&mut self) {
        let mut workspaces = Vec::new();
        for node in &self.view.nodes {
            collect_workspaces(node, &mut workspaces);
        }
        let mut scopes = vec![GLOBAL_SCOPE.to_owned()];
        for workspace in workspaces {
            if workspace != GLOBAL_SCOPE && !scopes.contains(&workspace) {
                scopes.push(workspace);
            }
        }
        if !self.scope.is_empty() && self.scope != GLOBAL_SCOPE && !scopes.contains(&self.scope) {
            scopes.push(self.scope.clone());
        }
        if let Some(anchor) = &self.quote_anchor
            && !anchor.workspace.is_empty()
            && anchor.workspace != GLOBAL_SCOPE
            && !scopes.contains(&anchor.workspace)
        {
            scopes.push(anchor.workspace.clone());
        }
        self.scopes = scopes;
    }

    fn refresh_quote_display(&mut self) {
        self.quote = match &self.quote_anchor {
            Some(anchor) => {
                let label = display_label(&anchor.label, &anchor.id);
                if presentation_contains_anchor(&self.view, anchor) {
                    label
                } else {
                    format!("{label}{REMOVED_QUOTE_SUFFIX}")
                }
            }
            None => String::new(),
        };
    }

    fn current_key(&self) -> ContextKey {
        self.quote_anchor
            .as_ref()
            .map(Anchor::key)
            .unwrap_or_else(|| ContextKey::scope(&self.scope))
    }

    fn switch_editor_to(&mut self, key: ContextKey) {
        let current_key = self.current_key();
        let current = std::mem::replace(&mut self.editor, text_editor::Content::new());
        self.drafts.insert(current_key, current);
        self.editor = self.drafts.remove(&key).unwrap_or_default();
    }

    fn switch_scope(&mut self, scope: String) {
        let scope = normalize_scope(scope);
        self.switch_editor_to(ContextKey::scope(&scope));
        self.scope = scope;
        self.quote_anchor = None;
        self.quote.clear();
        self.refresh_scopes();
        self.notice = self.manager_notice.clone();
    }

    fn select_quote(&mut self, anchor: Anchor) {
        let key = anchor.key();
        self.switch_editor_to(key);
        self.scope = anchor.workspace.clone();
        self.quote_anchor = Some(anchor);
        self.refresh_scopes();
        self.refresh_quote_display();
        self.notice = self.manager_notice.clone();
    }

    fn clear_quote(&mut self) {
        let Some(anchor) = self.quote_anchor.as_ref().cloned() else {
            return;
        };
        self.switch_editor_to(ContextKey::scope(&anchor.workspace));
        self.scope = anchor.workspace;
        self.quote_anchor = None;
        self.quote.clear();
        self.refresh_scopes();
        self.notice = self.manager_notice.clone();
    }

    fn escape(&mut self) {
        if self.history {
            self.history = false;
            return;
        }
        if self.quote_anchor.is_some() {
            self.clear_quote();
        }
    }

    fn submit(&mut self) {
        if !self.can_send {
            return;
        }
        let raw = self.editor.text();
        if raw.trim().is_empty() {
            return;
        }
        let body = normalize_lf(&raw);
        let outgoing = self.outgoing_message(&body);
        if self
            .backend
            .as_mut()
            .is_some_and(|backend| backend.submit(&outgoing))
        {
            self.editor = text_editor::Content::new();
            self.drafts.remove(&self.current_key());
        }
        self.sync_force();
    }

    fn outgoing_message(&self, body: &str) -> String {
        if let Some(anchor) = &self.quote_anchor {
            return with_context_prefix(&anchor.workspace, &anchor.id, &anchor.label, body);
        }
        if self.scope.is_empty() {
            body.to_owned()
        } else {
            with_context_prefix(&self.scope, "", "", body)
        }
    }

    fn stop(&mut self) {
        if !self.busy {
            return;
        }
        if let Some(backend) = self.backend.as_mut() {
            backend.stop();
        }
        self.sync_force();
    }

    fn reconnect(&mut self) {
        if !self.reconnect {
            return;
        }
        if let Some(backend) = self.backend.as_mut() {
            backend.reconnect();
        }
        self.sync_force();
    }

    fn allow_wake(&mut self) {
        if !self.can_allow {
            return;
        }
        if let Some(backend) = self.backend.as_mut() {
            backend.allow_wake();
        }
        self.sync_force();
    }

    fn cancel_wake(&mut self) {
        if !self.can_cancel {
            return;
        }
        if let Some(backend) = self.backend.as_mut() {
            backend.cancel_wake();
        }
        self.sync_force();
    }

    fn locate_external(&mut self, workspace: &str, item: &str, id: &str, label: &str) {
        match (self.external_opener)(workspace, item, id) {
            Ok(()) => {
                self.notice = self.manager_notice.clone();
            }
            Err(error) => {
                let detail = if error.trim().is_empty() {
                    "原会话不可用"
                } else {
                    error.trim()
                };
                self.notice = format!("{} · {}", display_label(label, id), detail);
            }
        }
    }

    fn minimize(&self) -> Task<Msg> {
        match self.window_id {
            Some(id) => window::minimize::<Msg>(id, true),
            None => Task::none(),
        }
    }

    fn toggle_maximize(&self) -> Task<Msg> {
        let Some(id) = self.window_id else {
            return Task::none();
        };
        window::is_maximized(id)
            .then(move |is_maximized| window::maximize::<Msg>(id, !is_maximized))
    }

    fn close(&self) -> Task<Msg> {
        match self.window_id {
            Some(id) => window::close::<Msg>(id),
            None => Task::none(),
        }
    }

    fn drag(&self) -> Task<Msg> {
        match self.window_id {
            Some(id) => window::drag::<Msg>(id),
            None => Task::none(),
        }
    }
}

#[derive(Serialize)]
struct ContextPayload<'a> {
    workspace: &'a str,
    id: &'a str,
    label: &'a str,
}

fn with_context_prefix(workspace: &str, id: &str, label: &str, body: &str) -> String {
    let encoded = serde_json::to_string(&ContextPayload {
        workspace,
        id,
        label,
    })
    .unwrap_or_default();
    format!("{CONTEXT_PREFIX} {encoded}\n{body}")
}

fn initial_window_size(work_area: Option<(f64, f64)>) -> Size {
    let Some((work_width, work_height)) = work_area.filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
        return Size::new(INITIAL_WINDOW_WIDTH as f32, INITIAL_WINDOW_HEIGHT as f32);
    };

    let width = (work_width - WORK_AREA_MARGIN).clamp(MIN_WINDOW_WIDTH, INITIAL_WINDOW_WIDTH);
    let height = (work_height - WORK_AREA_MARGIN).clamp(MIN_WINDOW_HEIGHT, INITIAL_WINDOW_HEIGHT);
    Size::new(width as f32, height as f32)
}

fn logical_work_area(width: f64, height: f64, dpi: u32) -> Option<(f64, f64)> {
    if width <= 0.0 || height <= 0.0 || dpi == 0 {
        return None;
    }
    let scale = f64::from(dpi) / 96.0;
    Some((width / scale, height / scale))
}

#[cfg(target_os = "windows")]
fn platform_work_area() -> Option<(f64, f64)> {
    use core::ffi::c_void;
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::{
        DPI_AWARENESS_UNAWARE, GetAwarenessFromDpiAwarenessContext, GetDpiForSystem,
        GetThreadDpiAwarenessContext,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

    let awareness = unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) };
    let dpi = if awareness == DPI_AWARENESS_UNAWARE {
        96
    } else {
        unsafe { GetDpiForSystem() }
    };
    let mut work_area: RECT = unsafe { std::mem::zeroed() };
    let succeeded = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            std::ptr::addr_of_mut!(work_area).cast::<c_void>(),
            0,
        )
    };
    if succeeded == 0 {
        return None;
    }

    let width = f64::from(work_area.right.checked_sub(work_area.left)?);
    let height = f64::from(work_area.bottom.checked_sub(work_area.top)?);
    logical_work_area(width, height, dpi)
}

#[cfg(not(target_os = "windows"))]
fn platform_work_area() -> Option<(f64, f64)> {
    None
}

fn resolve_initial_dark(theme_override: Option<bool>, system_dark: bool) -> bool {
    theme_override.unwrap_or(system_dark)
}

#[cfg(target_os = "windows")]
fn system_dark_theme() -> bool {
    use core::ffi::c_void;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut kind = 0u32;
    let mut data = 1u32;
    let mut data_size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut kind,
            std::ptr::addr_of_mut!(data).cast::<c_void>(),
            &mut data_size,
        )
    };
    status == 0 && data == 0
}

#[cfg(not(target_os = "windows"))]
fn system_dark_theme() -> bool {
    false
}

fn theme_override() -> Option<bool> {
    match std::env::var("RELAY_THEME") {
        Ok(value) if value.trim().eq_ignore_ascii_case("light") => Some(false),
        Ok(value) if value.trim().eq_ignore_ascii_case("dark") => Some(true),
        _ => None,
    }
}

pub(crate) fn open_external_session(
    _workspace: &str,
    _item: &str,
    _id: &str,
) -> Result<(), String> {
    Err("原会话不可用".to_owned())
}

fn normalize_scope(scope: String) -> String {
    if scope == GLOBAL_SCOPE {
        String::new()
    } else {
        scope
    }
}

fn display_label(label: &str, id: &str) -> String {
    let label = label.trim();
    if label.is_empty() {
        let id = id.trim();
        if id.is_empty() {
            "当前引用".to_owned()
        } else {
            single_line(id)
        }
    } else {
        single_line(label)
    }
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

fn compact_status(full: &str) -> String {
    let detail = full
        .split_once("｜状态：")
        .map(|(_, detail)| detail)
        .unwrap_or(full);
    if detail.trim().is_empty() {
        single_line(full)
    } else {
        single_line(detail)
    }
}

fn short_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut shortened: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    shortened.push('…');
    shortened
}

fn status_looks_like_error(detail: &str) -> bool {
    [
        "错误",
        "失败",
        "无法",
        "未配置",
        "尚未连接",
        "中断",
        "断开",
        "拒绝",
        "缺失",
        "不可用",
        "异常",
        "不存在",
    ]
    .iter()
    .any(|marker| detail.contains(marker))
}

fn last_assistant_body(history: &str) -> Option<String> {
    let history = normalize_lf(history);
    let marker = "管理模型（";
    let mut cursor = 0usize;
    let mut last_start = None;
    while let Some(offset) = history[cursor..].find(marker) {
        let absolute = cursor + offset;
        let boundary = absolute == 0 || history[..absolute].ends_with("\n\n");
        if boundary {
            last_start = Some(absolute);
        }
        cursor = absolute + marker.len();
    }
    let start = last_start?;
    let after_header = history[start..].split_once('\n')?.1;
    let boundaries = [
        "\n\n你（",
        "\n\n管理模型（",
        "\n\n系统提醒 · 非用户授权（",
        "\n\n[系统] ",
    ];
    let end = boundaries
        .iter()
        .filter_map(|boundary| after_header.find(*boundary))
        .min()
        .unwrap_or(after_header.len());
    Some(after_header[..end].to_owned())
}

fn meaningful_notice_tail(body: &str) -> String {
    let normalized = normalize_lf(body);
    let mut lines: Vec<&str> = normalized
        .lines()
        .map(str::trim)
        .filter(|line| meaningful_notice_line(line))
        .collect();
    if lines.len() > 2 {
        lines = lines.split_off(lines.len() - 2);
    }
    short_text(&lines.join("\n"), 180)
}

fn meaningful_notice_line(line: &str) -> bool {
    let line = line.trim();
    if line.is_empty()
        || matches!(
            line,
            "正在生成回复…" | "（无文本内容）" | "暂无对话。" | "暂无建议。" | "未预约唤醒。"
        )
    {
        return false;
    }
    ![
        "管理模型（",
        "你（",
        "系统提醒",
        "[系统]",
        "[tool",
        "tool_execution",
        "toolCall",
    ]
    .iter()
    .any(|marker| line.starts_with(marker))
}

fn derive_notice(view: &ManagerView) -> String {
    let detail = view
        .status
        .split_once("｜状态：")
        .map(|(_, detail)| detail)
        .unwrap_or(&view.status);
    if status_looks_like_error(detail) {
        return short_text(&single_line(detail), 180);
    }
    last_assistant_body(&view.history)
        .map(|body| meaningful_notice_tail(&body))
        .unwrap_or_default()
}

fn collect_item_ids(node: &Node, ids: &mut HashSet<String>) {
    match node {
        Node::Text { .. } => {}
        Node::Columns { children, .. } => {
            for child in children {
                collect_item_ids(child, ids);
            }
        }
        Node::Section { entries, .. } => {
            for entry in entries {
                ids.insert(entry.id.clone());
            }
        }
    }
}

fn insert_proposals_in_first_todo(nodes: &mut [Node], proposals: &[Item], inserted: &mut bool) {
    if *inserted {
        return;
    }
    for node in nodes {
        match node {
            Node::Columns { children, .. } => {
                insert_proposals_in_first_todo(children, proposals, inserted);
                if *inserted {
                    return;
                }
            }
            Node::Section { title, entries, .. } if title == "待办" => {
                entries.splice(0..0, proposals.iter().cloned());
                *inserted = true;
                return;
            }
            _ => {}
        }
    }
}

fn merge_presentation(mut view: PresentationView, proposals: Vec<Item>) -> PresentationView {
    let mut present = HashSet::new();
    for node in &view.nodes {
        collect_item_ids(node, &mut present);
    }
    let mut additions = Vec::new();
    for proposal in proposals {
        if present.insert(proposal.id.clone()) {
            additions.push(proposal);
        }
    }
    if view.nodes.is_empty() {
        view.nodes.push(Node::Columns {
            children: vec![
                Node::Section {
                    title: "在做".to_owned(),
                    dense: false,
                    entries: Vec::new(),
                },
                Node::Section {
                    title: "待办".to_owned(),
                    dense: false,
                    entries: additions,
                },
            ],
            weights: vec![58, 42],
        });
        return view;
    }
    if additions.is_empty() {
        return view;
    }
    let mut inserted = false;
    insert_proposals_in_first_todo(&mut view.nodes, &additions, &mut inserted);
    if !inserted {
        view.nodes.push(Node::Section {
            title: "待办".to_owned(),
            dense: false,
            entries: additions,
        });
    }
    view
}

fn collect_workspaces(node: &Node, workspaces: &mut Vec<String>) {
    match node {
        Node::Text { .. } => {}
        Node::Columns { children, .. } => {
            for child in children {
                collect_workspaces(child, workspaces);
            }
        }
        Node::Section { entries, .. } => {
            for entry in entries {
                if !entry.workspace.is_empty() && !workspaces.contains(&entry.workspace) {
                    workspaces.push(entry.workspace.clone());
                }
            }
        }
    }
}

fn presentation_contains_anchor(view: &PresentationView, anchor: &Anchor) -> bool {
    view.nodes
        .iter()
        .any(|node| node_contains_anchor(node, anchor))
}

fn node_contains_anchor(node: &Node, anchor: &Anchor) -> bool {
    match node {
        Node::Text { .. } => false,
        Node::Columns { children, .. } => children
            .iter()
            .any(|child| node_contains_anchor(child, anchor)),
        Node::Section { entries, .. } => entries
            .iter()
            .any(|entry| entry.id == anchor.id && entry.workspace == anchor.workspace),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::Link;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Default)]
    struct FakeShared {
        tick_changed: bool,
        next_view: Option<ManagerView>,
        next_presentation: Option<PresentationView>,
        next_proposals: Option<Vec<Item>>,
        tick_calls: usize,
        view_calls: usize,
        proposals_calls: usize,
        submitted: Vec<String>,
        submit_ok: bool,
        stopped: usize,
        reconnected: usize,
        allowed: usize,
        cancelled: usize,
        stop_clears_busy: bool,
    }

    struct FakeBackend {
        shared: Rc<RefCell<FakeShared>>,
        view: ManagerView,
        presentation: PresentationView,
        proposals: Vec<Item>,
    }

    impl ManagerBackend for FakeBackend {
        fn tick(&mut self) -> bool {
            let mut shared = self.shared.borrow_mut();
            shared.tick_calls += 1;
            let mut changed = std::mem::take(&mut shared.tick_changed);
            let next_view = shared.next_view.take();
            let next_presentation = shared.next_presentation.take();
            let next_proposals = shared.next_proposals.take();
            drop(shared);
            if let Some(view) = next_view {
                self.view = view;
                changed = true;
            }
            if let Some(presentation) = next_presentation {
                self.presentation = presentation;
                changed = true;
            }
            if let Some(proposals) = next_proposals {
                self.proposals = proposals;
                changed = true;
            }
            changed
        }

        fn submit(&mut self, text: &str) -> bool {
            let mut shared = self.shared.borrow_mut();
            shared.submitted.push(text.to_owned());
            shared.submit_ok
        }

        fn stop(&mut self) {
            let mut shared = self.shared.borrow_mut();
            shared.stopped += 1;
            if shared.stop_clears_busy {
                self.view.busy = false;
                self.view.status = "模型：Test｜状态：已停止".to_owned();
            }
        }

        fn reconnect(&mut self) {
            self.shared.borrow_mut().reconnected += 1;
        }

        fn allow_wake(&mut self) {
            self.shared.borrow_mut().allowed += 1;
        }

        fn cancel_wake(&mut self) {
            self.shared.borrow_mut().cancelled += 1;
        }

        fn view(&self) -> ManagerView {
            self.shared.borrow_mut().view_calls += 1;
            self.view.clone()
        }

        fn presentation(&self) -> &PresentationView {
            &self.presentation
        }

        fn proposals(&self) -> Vec<Item> {
            self.shared.borrow_mut().proposals_calls += 1;
            self.proposals.clone()
        }
    }

    fn manager_view() -> ManagerView {
        ManagerView {
            status: "模型：Test｜状态：就绪".to_owned(),
            history: "暂无对话。".to_owned(),
            notices: "暂无建议。".to_owned(),
            wake: "未预约唤醒。".to_owned(),
            busy: false,
            ready: true,
            disconnected: false,
            can_allow: false,
            can_cancel: false,
        }
    }

    fn item(id: &str, workspace: &str, title: &str) -> Item {
        Item {
            id: id.to_owned(),
            workspace: workspace.to_owned(),
            title: title.to_owned(),
            text: "说明".to_owned(),
            active: false,
            proposal: false,
            suggestion: String::new(),
            links: Vec::new(),
        }
    }

    fn presentation(entries: Vec<Item>) -> PresentationView {
        PresentationView {
            position: "end".to_owned(),
            placeholder: "跟 Relay 说…".to_owned(),
            nodes: vec![Node::Section {
                title: "在做".to_owned(),
                dense: false,
                entries,
            }],
        }
    }

    fn fake_app(
        presentation: PresentationView,
        proposals: Vec<Item>,
        view: ManagerView,
    ) -> (App, Rc<RefCell<FakeShared>>) {
        let shared = Rc::new(RefCell::new(FakeShared {
            submit_ok: true,
            stop_clears_busy: true,
            ..FakeShared::default()
        }));
        let backend = FakeBackend {
            shared: Rc::clone(&shared),
            view,
            presentation,
            proposals,
        };
        (App::from_backend(Box::new(backend), Some(false)), shared)
    }

    fn set_editor(app: &mut App, text: &str) {
        app.editor = text_editor::Content::with_text(text);
    }

    fn select_all(app: &mut App) {
        let _ = update(app, Msg::Edit(text_editor::Action::SelectAll));
    }

    #[test]
    fn reflow_keeps_scope_draft_and_selection() {
        let first = presentation(vec![
            item("bltinc-build", "BLTINC", "核对更新"),
            item("relay-build", "Relay", "核对更新"),
        ]);
        let (mut app, shared) = fake_app(first, Vec::new(), manager_view());

        set_editor(&mut app, "全局草稿");
        select_all(&mut app);
        assert_eq!(app.editor.selection().as_deref(), Some("全局草稿"));

        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        assert_eq!(app.scope, "BLTINC");
        assert!(app.editor.text().is_empty());
        set_editor(&mut app, "项目草稿");
        select_all(&mut app);
        assert_eq!(app.editor.selection().as_deref(), Some("项目草稿"));

        let reordered = presentation(vec![
            item("relay-build", "Relay", "核对更新"),
            item("bltinc-build", "BLTINC", "核对更新"),
        ]);
        {
            let mut state = shared.borrow_mut();
            state.tick_changed = true;
            state.next_presentation = Some(reordered);
        }
        let _ = update(&mut app, Msg::Tick);

        assert_eq!(app.scope, "BLTINC");
        assert_eq!(app.editor.text(), "项目草稿");
        assert_eq!(app.editor.selection().as_deref(), Some("项目草稿"));
        assert_eq!(app.scopes, vec!["全局", "Relay", "BLTINC"]);

        let _ = update(&mut app, Msg::Scope("全局".to_owned()));
        assert!(app.scope.is_empty());
        assert_eq!(app.editor.text(), "全局草稿");
        assert_eq!(app.editor.selection().as_deref(), Some("全局草稿"));

        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        assert_eq!(app.editor.text(), "项目草稿");
        assert_eq!(app.editor.selection().as_deref(), Some("项目草稿"));
    }

    #[test]
    fn same_title_in_different_workspaces_keeps_distinct_anchor_drafts() {
        let (mut app, shared) = fake_app(
            presentation(vec![
                item("bltinc-build", "BLTINC", "核对更新"),
                item("relay-build", "Relay", "核对更新"),
            ]),
            Vec::new(),
            manager_view(),
        );

        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        set_editor(&mut app, "BLTINC 项目草稿");

        let _ = update(
            &mut app,
            Msg::Quote {
                workspace: "Relay".to_owned(),
                id: "relay-build".to_owned(),
                label: "核对更新".to_owned(),
            },
        );
        assert!(app.editor.text().is_empty());
        set_editor(&mut app, "Relay 引用草稿");
        let _ = update(&mut app, Msg::Send);
        assert_eq!(
            shared.borrow().submitted,
            vec![
                "[讨论上下文，仅定位，不代表同意执行] {\"workspace\":\"Relay\",\"id\":\"relay-build\",\"label\":\"核对更新\"}\nRelay 引用草稿"
            ]
        );
        assert!(app.editor.text().is_empty());

        set_editor(&mut app, "Relay 后续草稿");
        let _ = update(
            &mut app,
            Msg::Quote {
                workspace: "BLTINC".to_owned(),
                id: "bltinc-build".to_owned(),
                label: "核对更新".to_owned(),
            },
        );
        assert!(app.editor.text().is_empty());
        set_editor(&mut app, "BLTINC 引用草稿");
        let _ = update(
            &mut app,
            Msg::Quote {
                workspace: "Relay".to_owned(),
                id: "relay-build".to_owned(),
                label: "核对更新".to_owned(),
            },
        );
        assert_eq!(app.editor.text(), "Relay 后续草稿");
        let _ = update(
            &mut app,
            Msg::Quote {
                workspace: "BLTINC".to_owned(),
                id: "bltinc-build".to_owned(),
                label: "核对更新".to_owned(),
            },
        );
        assert_eq!(app.editor.text(), "BLTINC 引用草稿");

        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        assert_eq!(app.editor.text(), "BLTINC 项目草稿");
        assert!(app.quote.is_empty());
    }

    #[test]
    fn removed_quote_keeps_anchor_and_escape_restores_project_draft() {
        let (mut app, shared) = fake_app(
            presentation(vec![item("build", "BLTINC", "核对更新")]),
            Vec::new(),
            manager_view(),
        );
        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        set_editor(&mut app, "项目草稿");
        let _ = update(
            &mut app,
            Msg::Quote {
                workspace: "BLTINC".to_owned(),
                id: "build".to_owned(),
                label: "核对更新".to_owned(),
            },
        );
        assert!(app.editor.text().is_empty());
        set_editor(&mut app, "正文");

        {
            let mut state = shared.borrow_mut();
            state.tick_changed = true;
            state.next_presentation = Some(presentation(Vec::new()));
        }
        let _ = update(&mut app, Msg::Tick);
        assert!(app.quote.contains("核对更新"));
        assert!(app.quote.contains("原引用已不在当前视图"));
        assert_eq!(app.editor.text(), "正文");

        let _ = update(&mut app, Msg::Send);
        assert_eq!(
            shared.borrow().submitted,
            vec![
                "[讨论上下文，仅定位，不代表同意执行] {\"workspace\":\"BLTINC\",\"id\":\"build\",\"label\":\"核对更新\"}\n正文"
            ]
        );
        assert!(app.editor.text().is_empty());

        set_editor(&mut app, "引用草稿");
        let _ = update(&mut app, Msg::Escape);
        assert!(app.quote.is_empty());
        assert_eq!(app.scope, "BLTINC");
        assert_eq!(app.editor.text(), "项目草稿");
    }

    #[test]
    fn submit_shortcut_submits_once() {
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        set_editor(&mut app, "正文");

        let _ = update(&mut app, Msg::SubmitShortcut);

        assert_eq!(shared.borrow().submitted, vec!["正文"]);
        assert!(app.editor.text().is_empty());
    }

    #[test]
    fn enter_edit_is_performed_directly() {
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        set_editor(&mut app, "正文");

        let _ = update(
            &mut app,
            Msg::Edit(text_editor::Action::Move(text_editor::Motion::DocumentEnd)),
        );
        let _ = update(
            &mut app,
            Msg::Edit(text_editor::Action::Edit(text_editor::Edit::Enter)),
        );

        assert_eq!(app.editor.text(), "正文\n");
        assert!(shared.borrow().submitted.is_empty());

        set_editor(&mut app, "正文");
        let _ = update(
            &mut app,
            Msg::Edit(text_editor::Action::Edit(text_editor::Edit::Enter)),
        );

        assert_eq!(app.editor.text(), "\n正文");
        assert!(shared.borrow().submitted.is_empty());
    }

    #[test]
    fn input_method_tracks_non_empty_composition() {
        use iced::advanced::input_method::Event as ImeEvent;
        use iced::event::{Event, Status};

        let (mut app, _) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        let window = window::Id::unique();
        let events = [
            (ImeEvent::Preedit("ni".to_owned(), None), true),
            (ImeEvent::Preedit(String::new(), None), false),
            (ImeEvent::Preedit("hao".to_owned(), None), true),
            (ImeEvent::Commit("你好".to_owned()), false),
            (ImeEvent::Preedit("shi".to_owned(), None), true),
            (ImeEvent::Closed, false),
        ];

        for (event, expected) in events {
            let message = shortcut_message(Event::InputMethod(event), Status::Captured, window)
                .expect("composition event should produce a message");
            let _ = update(&mut app, message);
            assert_eq!(app.ime_composing, expected);
        }
    }

    #[test]
    fn composer_focused_message_only_updates_focus_state() {
        let (mut app, _) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        assert!(!app.composer_focused);

        let _ = update(&mut app, Msg::ComposerFocused(true));
        assert!(app.composer_focused);

        let _ = update(&mut app, Msg::ComposerFocused(false));
        assert!(!app.composer_focused);
    }

    #[test]
    fn tab_and_escape_respect_captured_status() {
        use iced::event::Status;
        use iced::keyboard::Modifiers;
        use iced::keyboard::key::Named;

        assert!(matches!(
            named_shortcut(Named::Tab, Modifiers::NONE, Status::Ignored),
            Some(Msg::CycleFocus { backwards: false })
        ));
        assert!(matches!(
            named_shortcut(Named::Tab, Modifiers::SHIFT, Status::Ignored),
            Some(Msg::CycleFocus { backwards: true })
        ));
        assert!(matches!(
            named_shortcut(Named::Escape, Modifiers::NONE, Status::Ignored),
            Some(Msg::Escape)
        ));
        assert!(named_shortcut(Named::Tab, Modifiers::NONE, Status::Captured).is_none());
        assert!(matches!(
            named_shortcut(Named::Escape, Modifiers::NONE, Status::Captured),
            Some(Msg::CheckComposerFocus)
        ));
        assert!(named_shortcut(Named::Enter, Modifiers::CTRL, Status::Ignored).is_none());
    }

    #[test]
    fn pointer_events_request_composer_focus_check_before_capture_status() {
        use iced::event::{Event, Status};

        let window = window::Id::unique();
        let events = [
            Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
            Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Left,
            )),
            Event::Touch(iced::touch::Event::FingerPressed {
                id: iced::touch::Finger(0),
                position: iced::Point::ORIGIN,
            }),
            Event::Touch(iced::touch::Event::FingerLifted {
                id: iced::touch::Finger(0),
                position: iced::Point::ORIGIN,
            }),
        ];

        for event in events {
            assert!(matches!(
                shortcut_message(event, Status::Captured, window),
                Some(Msg::CheckComposerFocus)
            ));
        }
    }

    #[test]
    fn composition_blocks_sensitive_actions_until_it_ends() {
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        set_editor(&mut app, "组合正文");
        app.ime_composing = true;

        let _ = update(&mut app, Msg::Scope("BLTINC".to_owned()));
        let _ = update(&mut app, Msg::Send);
        let _ = update(&mut app, Msg::SubmitShortcut);
        let _ = update(&mut app, Msg::Escape);
        let _ = update(&mut app, Msg::CycleFocus { backwards: false });

        assert!(app.scope.is_empty());
        assert_eq!(app.editor.text(), "组合正文");
        assert!(shared.borrow().submitted.is_empty());

        let _ = update(&mut app, Msg::Composition(false));
        let _ = update(&mut app, Msg::SubmitShortcut);
        assert_eq!(shared.borrow().submitted, vec!["组合正文"]);
        assert!(app.editor.text().is_empty());
    }

    #[test]
    fn poll_interval_uses_fast_cadence_only_when_active() {
        let (mut app, _) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        assert_eq!(tick_interval(&app), IDLE_TICK_INTERVAL);

        app.busy = true;
        assert_eq!(tick_interval(&app), ACTIVE_TICK_INTERVAL);
        app.busy = false;

        app.wake = "稍后唤醒".to_owned();
        assert_eq!(tick_interval(&app), ACTIVE_TICK_INTERVAL);
        app.wake.clear();

        for status in ["连接中", "正在连接"] {
            app.status = status.to_owned();
            assert_eq!(tick_interval(&app), ACTIVE_TICK_INTERVAL);
        }
        app.status = "就绪".to_owned();
        assert_eq!(tick_interval(&app), IDLE_TICK_INTERVAL);
    }

    #[test]
    fn initial_window_size_fits_work_area_with_margin() {
        assert_eq!(
            initial_window_size(None),
            Size::new(INITIAL_WINDOW_WIDTH as f32, INITIAL_WINDOW_HEIGHT as f32)
        );
        assert_eq!(
            initial_window_size(Some((1200.0, 800.0))),
            Size::new(1068.0, 624.0)
        );
        assert_eq!(
            initial_window_size(Some((1000.0, 600.0))),
            Size::new(968.0, 568.0)
        );
        assert_eq!(
            initial_window_size(Some((800.0, 500.0))),
            Size::new(768.0, 468.0)
        );
    }

    #[test]
    fn physical_work_area_is_scaled_once_by_effective_dpi() {
        assert_eq!(
            logical_work_area(2880.0, 1800.0, 144),
            Some((1920.0, 1200.0))
        );
        assert_eq!(
            logical_work_area(1920.0, 1040.0, 96),
            Some((1920.0, 1040.0))
        );
        assert_eq!(logical_work_area(1920.0, 1040.0, 0), None);
    }

    #[test]
    fn theme_override_takes_priority_over_synchronous_system_theme() {
        assert!(resolve_initial_dark(Some(true), false));
        assert!(!resolve_initial_dark(Some(false), true));
        assert!(resolve_initial_dark(None, true));
        assert!(!resolve_initial_dark(None, false));
    }

    #[test]
    fn proposals_merge_once_at_the_front_of_first_todo() {
        let mut host = item("host:s-1", "Relay", "先核对更新");
        host.proposal = true;
        host.text = "依据：变化频繁。影响：减少返工。".to_owned();

        let raw = PresentationView {
            nodes: vec![
                Node::Section {
                    title: "待办".to_owned(),
                    dense: false,
                    entries: vec![item("model-1", "BLTINC", "模型条目")],
                },
                Node::Section {
                    title: "待办".to_owned(),
                    dense: false,
                    entries: vec![item("model-2", "Relay", "第二组")],
                },
            ],
            ..PresentationView::default()
        };
        let merged = merge_presentation(raw, vec![host.clone(), host.clone()]);
        let Node::Section { entries, .. } = &merged.nodes[0] else {
            panic!("expected first todo section");
        };
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, "host:s-1");
        assert!(entries[0].proposal);
        assert_eq!(entries[1].id, "model-1");
        let Node::Section { entries, .. } = &merged.nodes[1] else {
            panic!("expected second todo section");
        };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "model-2");

        let empty = merge_presentation(PresentationView::default(), vec![host]);
        let Node::Columns { children, .. } = &empty.nodes[0] else {
            panic!("expected default columns");
        };
        let Node::Section { title, entries, .. } = &children[1] else {
            panic!("expected todo column");
        };
        assert_eq!(title, "待办");
        assert_eq!(entries[0].id, "host:s-1");
    }

    #[test]
    fn external_only_passes_three_locators_and_reports_unavailable_session() {
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        let calls = Rc::new(RefCell::new(Vec::<(String, String, String)>::new()));
        let recorded = Rc::clone(&calls);
        app.external_opener = Box::new(move |workspace, item, id| {
            recorded
                .borrow_mut()
                .push((workspace.to_owned(), item.to_owned(), id.to_owned()));
            Err("原会话不可用".to_owned())
        });

        let _ = update(
            &mut app,
            Msg::External {
                workspace: "BLTINC".to_owned(),
                item: "build".to_owned(),
                id: "terminal-1".to_owned(),
                label: "核对日常版更新".to_owned(),
            },
        );

        assert_eq!(
            *calls.borrow(),
            vec![(
                "BLTINC".to_owned(),
                "build".to_owned(),
                "terminal-1".to_owned()
            )]
        );
        assert!(app.notice.contains("核对日常版更新"));
        assert!(app.notice.contains("原会话不可用"));
        assert!(shared.borrow().submitted.is_empty());
        assert_eq!(
            open_external_session("BLTINC", "build", "terminal-1"),
            Err("原会话不可用".to_owned())
        );
    }

    #[test]
    fn stop_and_disabled_send_follow_manager_state() {
        let mut view = manager_view();
        view.busy = true;
        view.ready = false;
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), view);
        set_editor(&mut app, "暂不发送");

        let _ = update(&mut app, Msg::Send);
        assert!(shared.borrow().submitted.is_empty());
        assert_eq!(app.editor.text(), "暂不发送");

        let _ = update(&mut app, Msg::Stop);
        assert_eq!(shared.borrow().stopped, 1);
        assert!(!app.busy);
        assert_eq!(app.status, "已停止");
        let _ = update(&mut app, Msg::Stop);
        assert_eq!(shared.borrow().stopped, 1);
    }

    #[test]
    fn idle_tick_does_not_clone_manager_view_or_proposals() {
        let (mut app, shared) = fake_app(presentation(Vec::new()), Vec::new(), manager_view());
        let baseline = {
            let state = shared.borrow();
            (state.view_calls, state.proposals_calls)
        };

        let _ = update(&mut app, Msg::Tick);
        {
            let state = shared.borrow();
            assert_eq!(state.tick_calls, 1);
            assert_eq!((state.view_calls, state.proposals_calls), baseline);
        }

        {
            let mut state = shared.borrow_mut();
            state.tick_changed = true;
            state.next_view = Some(manager_view());
        }
        let _ = update(&mut app, Msg::Tick);
        {
            let state = shared.borrow();
            assert_eq!(state.tick_calls, 2);
            assert_eq!(state.view_calls, baseline.0 + 1);
            assert_eq!(state.proposals_calls, baseline.1 + 1);
        }
    }

    #[test]
    fn notice_omits_placeholders_and_raw_model_markers() {
        let mut view = manager_view();
        view.history = "管理模型（流式输出中）\n正在生成回复…".to_owned();
        assert!(derive_notice(&view).is_empty());

        view.history =
            "你（已送达模型）\n原始输入\n\n管理模型（回复结束）\n已完成核对。".to_owned();
        let notice = derive_notice(&view);
        assert_eq!(notice, "已完成核对。");
        assert!(!notice.contains("管理模型（"));

        view.status = "模型：Test｜状态：Pi 连接中断：管道关闭".to_owned();
        assert_eq!(derive_notice(&view), "Pi 连接中断：管道关闭");
    }

    #[test]
    fn links_are_only_display_data_in_presentation() {
        let mut entry = item("task", "Relay", "任务");
        entry.links.push(Link {
            id: "session-1".to_owned(),
            label: "核对日常版更新".to_owned(),
        });
        let view = presentation(vec![entry]);
        let Node::Section { entries, .. } = &view.nodes[0] else {
            panic!("expected section");
        };
        assert_eq!(entries[0].links[0].id, "session-1");
    }
}
