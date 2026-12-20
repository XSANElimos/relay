use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const STATE_VERSION: u32 = 1;
const MAX_INPUT_BYTES: usize = 1024 * 1024;
const SUGGESTIONS_FILE: &str = "suggestions.json";
const STATE_FILE: &str = "inbox-state.json";
const MODELS_FILE: &str = "models.json";
const EXTERNAL_SOURCE_LABEL: &str = "外部自报";
const LOCAL_SOURCE_LABEL: &str = "Relay 本地规则";
const LOCAL_PRICING_PREFIX: &str = "missing-model-pricing:";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
static SAVE_COUNT: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EntryKind {
    External,
    LocalRule,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct EntryKey {
    kind: EntryKind,
    id: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct StoredEntry {
    kind: EntryKind,
    id: String,
    #[serde(default)]
    reported_source: Option<String>,
    #[serde(default)]
    task_id: Option<u64>,
    title: String,
    evidence: String,
    proposal: String,
    #[serde(default)]
    read: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredState {
    version: u32,
    entries: Vec<StoredEntry>,
}

impl Default for StoredState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            entries: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
struct ExternalSuggestion {
    id: String,
    source: String,
    #[serde(default)]
    task_id: Option<u64>,
    title: String,
    evidence: String,
    proposal: String,
}

#[derive(Debug, Deserialize)]
struct ModelRecord {
    id: String,
    enabled: bool,
    #[serde(default)]
    input_per_million: Option<u64>,
    #[serde(default)]
    output_per_million: Option<u64>,
}

pub struct Inbox {
    data_dir: Option<PathBuf>,
    state: StoredState,
    current: Option<EntryKey>,
    fatal_error: Option<String>,
    poll_errors: Vec<String>,
    action_error: Option<String>,
}

impl StoredEntry {
    fn key(&self) -> EntryKey {
        EntryKey {
            kind: self.kind,
            id: self.id.clone(),
        }
    }

    fn same_payload(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.id == other.id
            && self.reported_source == other.reported_source
            && self.task_id == other.task_id
            && self.title == other.title
            && self.evidence == other.evidence
            && self.proposal == other.proposal
    }

    fn source_label(&self) -> String {
        match self.kind {
            EntryKind::External => {
                let reported = self.reported_source.as_deref().unwrap_or("未提供");
                format!("{EXTERNAL_SOURCE_LABEL}（自报来源：{reported}）")
            }
            EntryKind::LocalRule => LOCAL_SOURCE_LABEL.to_owned(),
        }
    }
}

impl Inbox {
    pub fn open() -> Self {
        match default_data_dir() {
            Ok(data_dir) => Self::open_at(&data_dir),
            Err(error) => Self::unavailable(None, error),
        }
    }

    fn open_at(data_dir: &Path) -> Self {
        if let Err(error) = fs::create_dir_all(data_dir) {
            return Self::unavailable(
                Some(data_dir.to_path_buf()),
                format!("无法创建 Relay 数据目录 {}：{error}", data_dir.display()),
            );
        }

        let state_path = data_dir.join(STATE_FILE);
        let state = match load_state(&state_path) {
            Ok(Some(state)) => state,
            Ok(None) => StoredState::default(),
            Err(error) => {
                return Self::unavailable(Some(data_dir.to_path_buf()), error);
            }
        };

        let mut inbox = Self {
            data_dir: Some(data_dir.to_path_buf()),
            state,
            current: None,
            fatal_error: None,
            poll_errors: Vec::new(),
            action_error: None,
        };
        inbox.normalize_current();
        inbox
    }

    fn unavailable(data_dir: Option<PathBuf>, error: String) -> Self {
        Self {
            data_dir,
            state: StoredState::default(),
            current: None,
            fatal_error: Some(error),
            poll_errors: Vec::new(),
            action_error: None,
        }
    }

    pub fn poll(&mut self) {
        if self.fatal_error.is_some() {
            return;
        }
        let Some(data_dir) = self.data_dir.clone() else {
            return;
        };

        let mut errors = Vec::new();
        let mut additions = Vec::new();
        let mut known: HashMap<EntryKey, StoredEntry> = self
            .state
            .entries
            .iter()
            .cloned()
            .map(|entry| (entry.key(), entry))
            .collect();

        match read_external_suggestions(&data_dir.join(SUGGESTIONS_FILE)) {
            Ok(Some(suggestions)) => {
                for suggestion in suggestions {
                    let Some(candidate) = external_entry(suggestion) else {
                        continue;
                    };
                    consider_candidate(candidate, &mut known, &mut additions, &mut errors);
                }
            }
            Ok(None) => {}
            Err(error) => errors.push(error),
        }

        match read_local_pricing_rule(&data_dir.join(MODELS_FILE)) {
            Ok(Some(candidate)) => {
                consider_candidate(candidate, &mut known, &mut additions, &mut errors);
            }
            Ok(None) => {}
            Err(error) => errors.push(error),
        }

        if !additions.is_empty() {
            let mut draft = self.state.clone();
            draft.entries.extend(additions);
            match atomic_save(&data_dir.join(STATE_FILE), &draft) {
                Ok(()) => {
                    self.state = draft;
                    self.normalize_current();
                }
                Err(error) => errors.push(error),
            }
        }

        self.poll_errors = errors;
        if self.current.is_none() {
            self.normalize_current();
        }
    }
}

fn default_data_dir() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("RELAY_DATA_DIR")
        && !path.is_empty()
    {
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("LOCALAPPDATA")
        && !path.is_empty()
    {
        return Ok(PathBuf::from(path).join("Relay"));
    }
    Err("无法确定 Relay 数据目录：未设置 RELAY_DATA_DIR，且缺少 LOCALAPPDATA".to_owned())
}

fn load_state(path: &Path) -> Result<Option<StoredState>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "无法读取已读状态文件 {}：{error}；已停止写入以保留原文件",
                path.display()
            ));
        }
    };

    let state: StoredState = serde_json::from_slice(&bytes).map_err(|error| {
        format!(
            "已读状态文件 {} 内容无效：{error}；已停止写入以保留原文件",
            path.display()
        )
    })?;
    if state.version != STATE_VERSION {
        return Err(format!(
            "已读状态文件 {} 的版本 {} 不受支持；已停止写入以保留原文件",
            path.display(),
            state.version
        ));
    }

    let mut seen = HashSet::new();
    for entry in &state.entries {
        if !seen.insert(entry.key()) {
            return Err(format!(
                "已读状态文件 {} 含有重复记录；已停止写入以保留原文件",
                path.display()
            ));
        }
        let source_valid = match entry.kind {
            EntryKind::External => entry.reported_source.as_deref().is_some_and(is_valid_text),
            EntryKind::LocalRule => entry.reported_source.is_none(),
        };
        if !is_valid_text(&entry.id)
            || !source_valid
            || !is_valid_text(&entry.title)
            || !is_valid_text(&entry.evidence)
            || !is_valid_text(&entry.proposal)
        {
            return Err(format!(
                "已读状态文件 {} 含有无效字段；已停止写入以保留原文件",
                path.display()
            ));
        }
    }
    Ok(Some(state))
}

fn read_external_suggestions(path: &Path) -> Result<Option<Vec<ExternalSuggestion>>, String> {
    let Some(bytes) = read_limited(path, "建议文件")? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| {
        format!(
            "建议文件 {} 不是有效 UTF-8：{error}；已保留原有建议且不改写该文件",
            path.display()
        )
    })?;
    let suggestions = serde_json::from_str::<Vec<ExternalSuggestion>>(text).map_err(|error| {
        format!(
            "建议文件 {} 内容无效：{error}；已保留原有建议且不改写该文件",
            path.display()
        )
    })?;
    Ok(Some(suggestions))
}

fn read_local_pricing_rule(path: &Path) -> Result<Option<StoredEntry>, String> {
    let Some(bytes) = read_limited(path, "模型池文件")? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| {
        format!(
            "模型池文件 {} 不是有效 UTF-8：{error}，无法检查报价是否齐全",
            path.display()
        )
    })?;
    let models = serde_json::from_str::<Vec<ModelRecord>>(text).map_err(|error| {
        format!(
            "模型池文件 {} 内容无效：{error}，无法检查报价是否齐全",
            path.display()
        )
    })?;

    let missing_ids: BTreeSet<String> = models
        .into_iter()
        .filter(|model| {
            model.enabled
                && (model.input_per_million.is_none() || model.output_per_million.is_none())
        })
        .map(|model| model.id)
        .collect();
    if missing_ids.is_empty() {
        return Ok(None);
    }

    let sorted_ids: Vec<String> = missing_ids.into_iter().collect();
    let canonical = serde_json::to_string(&sorted_ids)
        .map_err(|error| format!("无法生成本地报价规则编号：{error}"))?;
    let labels: Vec<String> = sorted_ids
        .iter()
        .map(|id| {
            if id.trim().is_empty() {
                "（空 ID）".to_owned()
            } else {
                id.replace('\0', "�")
            }
        })
        .collect();
    let evidence = format!(
        "模型池中以下已启用型号缺少输入或输出单价：{}。",
        labels.join("、")
    );
    let proposal = "补价建议：请为这些型号补齐输入和输出报价（input_per_million、output_per_million）；暂时不使用时请停用（enabled=false）。未知费率不能按免费处理。".to_owned();

    Ok(Some(StoredEntry {
        kind: EntryKind::LocalRule,
        id: format!("{LOCAL_PRICING_PREFIX}{canonical}"),
        reported_source: None,
        task_id: None,
        title: "有模型缺少报价".to_owned(),
        evidence,
        proposal,
        read: false,
    }))
}

fn read_limited(path: &Path, label: &str) -> Result<Option<Vec<u8>>, String> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "无法读取{label} {}：{error}；已保留现有建议",
                path.display()
            ));
        }
    };
    let mut reader = file.take((MAX_INPUT_BYTES as u64) + 1);
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).map_err(|error| {
        format!(
            "读取{label} {} 失败：{error}；已保留现有建议",
            path.display()
        )
    })?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "{label} {} 超过 1 MiB 输入上限；已保留现有建议且不改写该文件",
            path.display()
        ));
    }
    Ok(Some(bytes))
}

fn external_entry(suggestion: ExternalSuggestion) -> Option<StoredEntry> {
    if !is_valid_text(&suggestion.id)
        || !is_valid_text(&suggestion.source)
        || !is_valid_text(&suggestion.title)
        || !is_valid_text(&suggestion.evidence)
        || !is_valid_text(&suggestion.proposal)
    {
        return None;
    }
    Some(StoredEntry {
        kind: EntryKind::External,
        id: suggestion.id,
        reported_source: Some(suggestion.source),
        task_id: suggestion.task_id,
        title: suggestion.title,
        evidence: suggestion.evidence,
        proposal: suggestion.proposal,
        read: false,
    })
}

fn is_valid_text(value: &str) -> bool {
    !value.trim().is_empty() && !value.contains('\0')
}

fn consider_candidate(
    candidate: StoredEntry,
    known: &mut HashMap<EntryKey, StoredEntry>,
    additions: &mut Vec<StoredEntry>,
    errors: &mut Vec<String>,
) {
    let key = candidate.key();
    if let Some(existing) = known.get(&key) {
        if !existing.same_payload(&candidate) {
            let label = match candidate.kind {
                EntryKind::External => "外部自报",
                EntryKind::LocalRule => "本地规则",
            };
            errors.push(format!(
                "建议冲突：{label} ID「{}」内容与已保留记录不同，已保留旧条且未覆盖历史",
                candidate.id
            ));
        }
        return;
    }
    known.insert(key, candidate.clone());
    additions.push(candidate);
}

fn atomic_save(path: &Path, state: &StoredState) -> Result<(), String> {
    #[cfg(test)]
    SAVE_COUNT.fetch_add(1, Ordering::SeqCst);

    let parent = path
        .parent()
        .ok_or_else(|| format!("无法确定状态文件 {} 的父目录", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("无法创建状态文件目录 {}：{error}", parent.display()))?;

    let mut bytes =
        serde_json::to_vec_pretty(state).map_err(|error| format!("无法序列化已读状态：{error}"))?;
    bytes.push(b'\n');
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(
        ".inbox-state.json.tmp-{}-{counter}",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|error| format!("无法创建临时状态文件 {}：{error}", temp_path.display()))?;

    let write_result = (|| -> io::Result<()> {
        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()
    })();
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "无法写入临时状态文件 {}：{error}；原状态未改动",
            temp_path.display()
        ));
    }

    if let Err(error) = fs::rename(&temp_path, path) {
        let _ = fs::remove_file(&temp_path);
        return Err(format!(
            "无法原子保存已读状态 {}：{error}；原状态未改动",
            path.display()
        ));
    }
    Ok(())
}

impl Inbox {
    pub fn caption(&self) -> String {
        if self.has_errors() {
            "建议 (!)".to_owned()
        } else {
            format!("建议 ({})", self.unread_count())
        }
    }

    pub fn view(&self) -> String {
        let mut lines = Vec::new();
        let order = self.ordered_keys();

        if order.is_empty() {
            lines.push("当前没有建议。".to_owned());
        } else {
            let active_key = self
                .current
                .as_ref()
                .filter(|key| order.iter().any(|known| known == *key))
                .cloned()
                .or_else(|| order.first().cloned());

            if let Some(active_key) = active_key {
                if let Some(position) = order.iter().position(|key| key == &active_key) {
                    lines.push(format!("位置：第 {} / {} 条", position + 1, order.len()));
                }
                if let Some(entry) = self
                    .state
                    .entries
                    .iter()
                    .find(|entry| entry.key() == active_key)
                {
                    lines.push(format!("编号：{}", entry.id));
                    lines.push(format!("来源：{}", entry.source_label()));
                    match entry.task_id {
                        Some(task_id) => lines.push(format!("关联任务：{task_id}")),
                        None => lines.push("关联任务：无".to_owned()),
                    }
                    lines.push(format!(
                        "状态：{}",
                        if entry.read { "已读" } else { "未读" }
                    ));
                    lines.push(format!("标题：{}", entry.title));
                    lines.push("依据：".to_owned());
                    lines.push(entry.evidence.clone());
                    lines.push("建议：".to_owned());
                    lines.push(entry.proposal.clone());
                }
            }
        }

        let errors = self.error_messages();
        if !errors.is_empty() {
            lines.push(String::new());
            lines.push("错误：".to_owned());
            for error in errors {
                lines.push(format!("- {error}"));
            }
        }

        lines.push(String::new());
        lines.push("本地文件：".to_owned());
        match &self.data_dir {
            Some(data_dir) => {
                lines.push(format!(
                    "- 建议来源：{}",
                    data_dir.join(SUGGESTIONS_FILE).display()
                ));
                lines.push(format!(
                    "- 已读状态：{}",
                    data_dir.join(STATE_FILE).display()
                ));
                lines.push(format!(
                    "- 模型池：{}",
                    data_dir.join(MODELS_FILE).display()
                ));
            }
            None => lines.push("- 无法确定数据目录".to_owned()),
        }
        lines.join("\n")
    }

    pub fn advance(&mut self) {
        let order = self.ordered_keys();
        if order.is_empty() {
            self.current = None;
            return;
        }

        let next = match self
            .current
            .as_ref()
            .and_then(|current| order.iter().position(|key| key == current))
        {
            Some(position) => (position + 1) % order.len(),
            None => 0,
        };
        self.current = Some(order[next].clone());
    }

    pub fn mark_read(&mut self) -> Result<(), String> {
        if let Some(error) = &self.fatal_error {
            return Err(error.clone());
        }
        let Some(current) = self.current.clone() else {
            let error = "当前没有可标记为已读的建议".to_owned();
            self.action_error = Some(error.clone());
            return Err(error);
        };
        let Some(index) = self
            .state
            .entries
            .iter()
            .position(|entry| entry.key() == current)
        else {
            let error = "当前建议已不在本地历史中".to_owned();
            self.action_error = Some(error.clone());
            return Err(error);
        };

        let next_unread = self.next_unread_after(&current);
        if self.state.entries[index].read {
            self.action_error = None;
            if let Some(next) = next_unread {
                self.current = Some(next);
            }
            return Ok(());
        }

        let Some(data_dir) = &self.data_dir else {
            let error = "无法确定 Relay 数据目录".to_owned();
            self.action_error = Some(error.clone());
            return Err(error);
        };
        let mut draft = self.state.clone();
        draft.entries[index].read = true;
        match atomic_save(&data_dir.join(STATE_FILE), &draft) {
            Ok(()) => {
                self.state = draft;
                self.action_error = None;
                self.current = Some(next_unread.unwrap_or(current));
                Ok(())
            }
            Err(error) => {
                self.action_error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn has_errors(&self) -> bool {
        self.fatal_error.is_some() || !self.poll_errors.is_empty() || self.action_error.is_some()
    }

    fn error_messages(&self) -> Vec<&str> {
        let mut errors = Vec::new();
        if let Some(error) = &self.fatal_error {
            errors.push(error.as_str());
        }
        errors.extend(self.poll_errors.iter().map(String::as_str));
        if let Some(error) = &self.action_error {
            errors.push(error.as_str());
        }
        errors
    }

    fn unread_count(&self) -> usize {
        self.state
            .entries
            .iter()
            .filter(|entry| !entry.read)
            .count()
    }

    fn ordered_keys(&self) -> Vec<EntryKey> {
        let unread = self
            .state
            .entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| !entry.read)
            .map(|(_, entry)| entry.key());
        let read = self
            .state
            .entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| entry.read)
            .map(|(_, entry)| entry.key());
        unread.chain(read).collect()
    }

    fn normalize_current(&mut self) {
        if self.current.as_ref().is_some_and(|current| {
            self.state
                .entries
                .iter()
                .any(|entry| entry.key() == *current)
        }) {
            return;
        }
        self.current = self.ordered_keys().into_iter().next();
    }

    fn next_unread_after(&self, current: &EntryKey) -> Option<EntryKey> {
        let unread: Vec<EntryKey> = self
            .state
            .entries
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, entry)| !entry.read)
            .map(|(_, entry)| entry.key())
            .collect();
        if unread.is_empty() {
            return None;
        }

        if let Some(position) = unread.iter().position(|key| key == current) {
            if unread.len() == 1 {
                return None;
            }
            return Some(unread[(position + 1) % unread.len()].clone());
        }
        Some(unread[0].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Mutex, MutexGuard};

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new() -> Self {
            let counter = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                env::temp_dir().join(format!("relay-inbox-test-{}-{counter}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn lock_tests() -> MutexGuard<'static, ()> {
        TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_json(path: &Path, value: &Value) {
        fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn suggestion(id: &str, title: &str) -> Value {
        json!({
            "id": id,
            "source": "测试来源",
            "task_id": 7,
            "title": title,
            "evidence": format!("{title}的依据"),
            "proposal": format!("{title}的建议")
        })
    }

    fn persisted_state(data_dir: &Path) -> StoredState {
        serde_json::from_slice(&fs::read(data_dir.join(STATE_FILE)).unwrap()).unwrap()
    }

    #[test]
    fn deduplicates_filters_invalid_text_and_keeps_current_selection() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        let suggestions_path = dir.path().join(SUGGESTIONS_FILE);
        let suggestions = json!([
            {
                "id": "older",
                "source": "外部工具",
                "task_id": 7,
                "title": "旧标题",
                "evidence": "旧依据",
                "proposal": "旧建议"
            },
            {
                "id": "newer",
                "source": "脚本",
                "task_id": null,
                "title": "新标题",
                "evidence": "新依据\n第二行",
                "proposal": "新建议"
            },
            {
                "id": "newer",
                "source": "脚本",
                "task_id": null,
                "title": "新标题",
                "evidence": "新依据\n第二行",
                "proposal": "新建议"
            },
            {
                "id": "",
                "source": "空字段",
                "task_id": null,
                "title": "应排除",
                "evidence": "依据",
                "proposal": "建议"
            },
            {
                "id": "blank",
                "source": "空字段",
                "task_id": null,
                "title": "   ",
                "evidence": "依据",
                "proposal": "建议"
            },
            {
                "id": "nul",
                "source": "NUL",
                "task_id": null,
                "title": "坏\u{0000}题",
                "evidence": "依据",
                "proposal": "建议"
            }
        ]);
        write_json(&suggestions_path, &suggestions);

        let mut inbox = Inbox::open_at(dir.path());
        let saves_before = SAVE_COUNT.load(Ordering::SeqCst);
        inbox.poll();

        assert_eq!(inbox.caption(), "建议 (2)");
        assert_eq!(inbox.state.entries.len(), 2);
        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_before + 1);

        let view = inbox.view();
        assert!(view.contains("位置：第 1 / 2 条"));
        assert!(view.contains("标题：新标题"));
        assert!(view.contains("状态：未读"));
        assert!(view.contains("来源：外部自报（自报来源：脚本）"));
        assert!(view.contains("新依据\n第二行"));
        assert!(view.contains("新建议"));
        assert!(view.contains("suggestions.json"));
        assert!(view.contains(STATE_FILE));
        assert!(view.contains(MODELS_FILE));

        let reordered = json!([suggestions[1].clone(), suggestions[0].clone()]);
        write_json(&suggestions_path, &reordered);
        let saves_after_first = SAVE_COUNT.load(Ordering::SeqCst);
        inbox.poll();
        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_after_first);
        assert_eq!(inbox.state.entries.len(), 2);
        assert!(inbox.view().contains("标题：新标题"));

        let with_newest = json!([
            suggestion("latest", "最新标题"),
            suggestions[1].clone(),
            suggestions[0].clone()
        ]);
        write_json(&suggestions_path, &with_newest);
        inbox.poll();
        assert_eq!(inbox.caption(), "建议 (3)");
        assert!(inbox.view().contains("标题：新标题"));
        assert!(inbox.view().contains("位置：第 2 / 3 条"));
    }

    #[test]
    fn preserves_read_state_across_restart_and_moves_to_next_unread() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        write_json(
            &dir.path().join(SUGGESTIONS_FILE),
            &json!([suggestion("one", "第一条"), suggestion("two", "第二条")]),
        );

        let mut inbox = Inbox::open_at(dir.path());
        inbox.poll();
        assert_eq!(inbox.caption(), "建议 (2)");
        assert!(inbox.view().contains("编号：two"));

        inbox.advance();
        assert_eq!(inbox.caption(), "建议 (2)");
        assert!(inbox.view().contains("编号：one"));
        assert!(inbox.view().contains("状态：未读"));
        inbox.advance();
        assert!(inbox.view().contains("编号：two"));

        inbox.mark_read().unwrap();
        assert_eq!(inbox.caption(), "建议 (1)");
        assert!(inbox.view().contains("编号：one"));
        assert!(inbox.view().contains("状态：未读"));
        drop(inbox);

        let mut restarted = Inbox::open_at(dir.path());
        assert_eq!(restarted.caption(), "建议 (1)");
        assert!(restarted.view().contains("编号：one"));
        assert!(restarted.view().contains("状态：未读"));
        let persisted = persisted_state(dir.path());
        assert!(
            persisted
                .entries
                .iter()
                .find(|entry| entry.id == "two")
                .unwrap()
                .read
        );
        assert!(
            !persisted
                .entries
                .iter()
                .find(|entry| entry.id == "one")
                .unwrap()
                .read
        );

        restarted.advance();
        assert!(restarted.view().contains("编号：two"));
        assert!(restarted.view().contains("状态：已读"));
        restarted.mark_read().unwrap();
        assert!(restarted.view().contains("编号：one"));

        restarted.mark_read().unwrap();
        assert_eq!(restarted.caption(), "建议 (0)");
        assert!(restarted.view().contains("编号：one"));
        assert!(restarted.view().contains("状态：已读"));
        drop(restarted);

        let reopened = Inbox::open_at(dir.path());
        assert_eq!(reopened.caption(), "建议 (0)");
        assert!(reopened.view().contains("状态：已读"));
        assert!(reopened.view().contains("编号：two"));
    }

    #[test]
    fn reports_conflict_and_keeps_old_entry() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        let suggestions_path = dir.path().join(SUGGESTIONS_FILE);
        write_json(&suggestions_path, &json!([suggestion("same", "旧标题")]));

        let mut inbox = Inbox::open_at(dir.path());
        inbox.poll();
        let state_before = fs::read(dir.path().join(STATE_FILE)).unwrap();
        let saves_before = SAVE_COUNT.load(Ordering::SeqCst);

        write_json(&suggestions_path, &json!([suggestion("same", "新标题")]));
        inbox.poll();

        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_before);
        assert_eq!(fs::read(dir.path().join(STATE_FILE)).unwrap(), state_before);
        assert_eq!(inbox.caption(), "建议 (!)");
        let view = inbox.view();
        assert!(view.contains("建议冲突"));
        assert!(view.contains("same"));
        assert!(view.contains("已保留旧条"));
        assert!(view.contains("标题：旧标题"));
        assert!(!view.contains("新标题"));

        write_json(
            &suggestions_path,
            &json!([
                suggestion("fresh", "先到标题"),
                suggestion("fresh", "后到标题")
            ]),
        );
        inbox.poll();
        let fresh = inbox
            .state
            .entries
            .iter()
            .find(|entry| entry.id == "fresh")
            .unwrap();
        assert_eq!(fresh.title, "先到标题");
        assert!(inbox.caption() == "建议 (!)");
    }

    #[test]
    fn bad_source_and_corrupt_state_are_reported_without_overwrite() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        let suggestions_path = dir.path().join(SUGGESTIONS_FILE);
        write_json(&suggestions_path, &json!([suggestion("kept", "仍然保留")]));

        let mut inbox = Inbox::open_at(dir.path());
        inbox.poll();
        let state_before = fs::read(dir.path().join(STATE_FILE)).unwrap();
        let saves_before = SAVE_COUNT.load(Ordering::SeqCst);
        let bad_source = b"{not valid json".to_vec();
        fs::write(&suggestions_path, &bad_source).unwrap();

        inbox.poll();

        assert_eq!(inbox.caption(), "建议 (!)");
        let view = inbox.view();
        assert!(view.contains("标题：仍然保留"));
        assert!(view.contains("错误："));
        assert!(view.contains("建议文件"));
        assert!(view.contains("内容无效"));
        assert!(view.contains("suggestions.json"));
        assert!(view.contains("inbox-state.json"));
        assert_eq!(fs::read(&suggestions_path).unwrap(), bad_source);
        assert_eq!(fs::read(dir.path().join(STATE_FILE)).unwrap(), state_before);
        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_before);

        let oversized = vec![b' '; MAX_INPUT_BYTES + 1];
        fs::write(&suggestions_path, oversized).unwrap();
        inbox.poll();
        assert!(inbox.view().contains("超过 1 MiB 输入上限"));
        assert_eq!(fs::read(dir.path().join(STATE_FILE)).unwrap(), state_before);

        let corrupt_dir = TestDir::new();
        let state_path = corrupt_dir.path().join(STATE_FILE);
        let corrupt_state = b"{\"version\":1,\"entries\":[".to_vec();
        fs::write(&state_path, &corrupt_state).unwrap();
        let mut corrupt = Inbox::open_at(corrupt_dir.path());
        assert_eq!(corrupt.caption(), "建议 (!)");
        assert!(corrupt.view().contains("已读状态文件"));
        assert!(corrupt.view().contains("内容无效"));
        assert!(corrupt.view().contains(STATE_FILE));
        corrupt.poll();
        assert!(corrupt.mark_read().is_err());
        assert_eq!(fs::read(&state_path).unwrap(), corrupt_state);
    }

    #[test]
    fn local_pricing_rule_is_sorted_deduplicated_and_namespaced() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        let models_path = dir.path().join(MODELS_FILE);
        write_json(
            &models_path,
            &json!([
                {
                    "id": "zeta",
                    "enabled": true,
                    "input_per_million": 1,
                    "output_per_million": null
                },
                {
                    "id": "alpha",
                    "enabled": true,
                    "output_per_million": 2
                },
                {
                    "id": "alpha",
                    "enabled": true,
                    "input_per_million": null,
                    "output_per_million": 3
                },
                {
                    "id": "disabled",
                    "enabled": false,
                    "input_per_million": null,
                    "output_per_million": null
                },
                {
                    "id": "ready",
                    "enabled": true,
                    "input_per_million": 1,
                    "output_per_million": 2
                }
            ]),
        );

        let mut inbox = Inbox::open_at(dir.path());
        let saves_before = SAVE_COUNT.load(Ordering::SeqCst);
        inbox.poll();

        assert_eq!(inbox.caption(), "建议 (1)");
        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_before + 1);
        assert_eq!(inbox.state.entries.len(), 1);
        let local = &inbox.state.entries[0];
        assert_eq!(local.kind, EntryKind::LocalRule);
        assert_eq!(local.title, "有模型缺少报价");
        assert_eq!(local.evidence.matches("alpha").count(), 1);
        assert_eq!(local.evidence.matches("zeta").count(), 1);
        assert!(!local.evidence.contains("disabled"));
        assert!(!local.evidence.contains("ready"));
        assert!(local.proposal.contains("补价建议"));
        assert!(local.proposal.contains("input_per_million"));
        assert!(local.proposal.contains("output_per_million"));
        let view = inbox.view();
        assert!(view.contains("来源：Relay 本地规则"));
        assert!(view.contains("有模型缺少报价"));
        assert!(view.contains("alpha、zeta"));

        let local_id = local.id.clone();
        let saves_after_local = SAVE_COUNT.load(Ordering::SeqCst);
        write_json(
            &models_path,
            &json!([
                {
                    "id": "ready",
                    "enabled": true,
                    "input_per_million": 1,
                    "output_per_million": 2
                },
                {
                    "id": "alpha",
                    "enabled": true,
                    "output_per_million": 2
                },
                {
                    "id": "zeta",
                    "enabled": true,
                    "input_per_million": 1,
                    "output_per_million": null
                }
            ]),
        );
        inbox.poll();
        assert_eq!(SAVE_COUNT.load(Ordering::SeqCst), saves_after_local);
        assert_eq!(inbox.state.entries.len(), 1);

        write_json(
            &dir.path().join(SUGGESTIONS_FILE),
            &json!([{
                "id": local_id,
                "source": "外部同名来源",
                "task_id": null,
                "title": "外部同名建议",
                "evidence": "外部依据",
                "proposal": "外部建议"
            }]),
        );
        inbox.poll();

        assert_eq!(inbox.caption(), "建议 (2)");
        assert!(inbox.poll_errors.is_empty());
        assert!(
            inbox
                .state
                .entries
                .iter()
                .any(|entry| entry.kind == EntryKind::LocalRule && entry.id == local_id)
        );
        assert!(
            inbox
                .state
                .entries
                .iter()
                .any(|entry| entry.kind == EntryKind::External && entry.id == local_id)
        );
        assert!(inbox.view().contains("来源：Relay 本地规则"));
    }

    #[test]
    fn failed_mark_read_save_keeps_unread_and_reports_error() {
        let _guard = lock_tests();
        let dir = TestDir::new();
        write_json(
            &dir.path().join(SUGGESTIONS_FILE),
            &json!([suggestion("pending", "尚未确认")]),
        );
        let mut inbox = Inbox::open_at(dir.path());
        inbox.poll();
        assert_eq!(inbox.caption(), "建议 (1)");

        let state_path = dir.path().join(STATE_FILE);
        fs::remove_file(&state_path).unwrap();
        fs::create_dir(&state_path).unwrap();

        let error = inbox.mark_read().unwrap_err();
        assert!(error.contains("无法原子保存已读状态"));
        assert_eq!(inbox.caption(), "建议 (!)");
        assert!(!inbox.state.entries[0].read);
        let view = inbox.view();
        assert!(view.contains("错误："));
        assert!(view.contains("原状态未改动"));
        assert!(view.contains("状态：未读"));
        assert!(view.contains("标题：尚未确认"));
    }
}
