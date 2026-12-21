use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SETTINGS_VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    pub initialized: bool,
    pub workspace_path: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoadState {
    Ready(Settings),
    NeedsSetup(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SettingsPaths {
    pub file: PathBuf,
}

impl SettingsPaths {
    pub fn from_environment() -> Result<Self, String> {
        Self::from_local_app_data(env::var_os("LOCALAPPDATA"))
    }

    pub fn from_local_app_data(local_app_data: Option<OsString>) -> Result<Self, String> {
        let Some(raw) = local_app_data else {
            return Err("未设置 LOCALAPPDATA，无法确定 Relay 设置位置".to_owned());
        };
        let base = PathBuf::from(raw);
        if !base.is_absolute() {
            return Err("LOCALAPPDATA 必须是绝对路径".to_owned());
        }
        Ok(Self {
            file: base.join("Relay").join("settings.json"),
        })
    }
}

pub fn default_workspace_path(
    user_profile: Option<OsString>,
    home: Option<OsString>,
) -> Result<PathBuf, String> {
    let Some(raw) = user_profile.or(home) else {
        return Err("无法确定用户文档目录".to_owned());
    };
    let profile = PathBuf::from(raw);
    if !profile.is_absolute() {
        return Err("用户目录必须是绝对路径".to_owned());
    }
    Ok(profile.join("Documents").join("Relay"))
}

pub fn load_from(paths: &SettingsPaths) -> LoadState {
    let bytes = match fs::read(&paths.file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return LoadState::NeedsSetup("首次启动：请选择 Relay 工作区".to_owned());
        }
        Err(error) => {
            return LoadState::NeedsSetup(format!("无法读取 Relay 设置：{error}"));
        }
    };
    let settings: Settings = match serde_json::from_slice(&bytes) {
        Ok(settings) => settings,
        Err(error) => return LoadState::NeedsSetup(format!("Relay 设置格式无效：{error}")),
    };
    if settings.version != SETTINGS_VERSION {
        return LoadState::NeedsSetup(format!("Relay 设置版本不受支持：{}", settings.version));
    }
    if !settings.initialized {
        return LoadState::NeedsSetup("Relay 尚未完成首次设置".to_owned());
    }
    match validate_workspace(&settings.workspace_path) {
        Ok(workspace) if same_path(&workspace, &settings.workspace_path) => {
            LoadState::Ready(settings)
        }
        Ok(_) => LoadState::NeedsSetup("设置中的工作区路径不是规范绝对路径".to_owned()),
        Err(error) => LoadState::NeedsSetup(error),
    }
}

pub fn save_to(paths: &SettingsPaths, workspace: &Path) -> Result<Settings, String> {
    let canonical = validate_workspace(workspace)?;
    let settings = Settings {
        version: SETTINGS_VERSION,
        initialized: true,
        workspace_path: canonical,
    };
    let parent = paths
        .file
        .parent()
        .ok_or_else(|| "Relay 设置文件缺少父目录".to_owned())?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("无法创建 Relay 设置目录 {}：{error}", parent.display()))?;
    let bytes = serde_json::to_vec_pretty(&settings)
        .map_err(|error| format!("无法序列化 Relay 设置：{error}"))?;
    let temporary = paths.file.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos())
    ));
    let write_result = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
            .map_err(|error| format!("无法创建临时设置文件 {}：{error}", temporary.display()))?;
        file.write_all(&bytes)
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("无法写入临时设置文件 {}：{error}", temporary.display()))?;
        drop(file);
        fs::rename(&temporary, &paths.file)
            .map_err(|error| format!("无法替换 Relay 设置 {}：{error}", paths.file.display()))
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result?;
    Ok(settings)
}

pub fn validate_workspace(path: &Path) -> Result<PathBuf, String> {
    validate_workspace_shape(path)?;
    check_existing_ancestors(path)?;
    let metadata =
        fs::symlink_metadata(path).map_err(|error| format!("工作区目录不可用：{error}"))?;
    if is_link_or_reparse_point(&metadata) {
        return Err("工作区不能是符号链接或目录联接".to_owned());
    }
    if !metadata.is_dir() {
        return Err("工作区路径不是目录".to_owned());
    }
    let canonical =
        fs::canonicalize(path).map_err(|error| format!("无法确认工作区真实路径：{error}"))?;
    let canonical_metadata = fs::symlink_metadata(&canonical)
        .map_err(|error| format!("无法确认工作区真实路径：{error}"))?;
    if is_link_or_reparse_point(&canonical_metadata) || !canonical_metadata.is_dir() {
        return Err("工作区真实路径不是普通目录".to_owned());
    }
    if !same_path(path, &canonical) {
        return Err("工作区路径包含别名或跳转".to_owned());
    }
    fs::read_dir(&canonical).map_err(|error| format!("工作区目录不可访问：{error}"))?;
    let probe = canonical.join(format!(
        ".relay-write-probe-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos())
    ));
    let probe_result = OpenOptions::new().create_new(true).write(true).open(&probe);
    match probe_result {
        Ok(mut file) => {
            let write_result = file.write_all(b"relay").and_then(|_| file.sync_all());
            drop(file);
            let _ = fs::remove_file(&probe);
            write_result.map_err(|error| format!("工作区目录不可写：{error}"))?;
        }
        Err(error) => return Err(format!("工作区目录不可写：{error}")),
    }
    Ok(display_path(&canonical))
}

pub fn create_workspace(path: &Path) -> Result<PathBuf, String> {
    validate_workspace_shape(path)?;
    let existing = check_existing_ancestors(path)?;
    if same_path(&existing, path) {
        return validate_workspace(path);
    }
    let relative = path
        .strip_prefix(&existing)
        .map_err(|_| "无法确定待创建工作区的相对组件".to_owned())?;
    let mut current = existing;
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err("工作区路径包含不支持的组件".to_owned());
        };
        ensure_directory_component(&current)?;
        current.push(segment);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(format!("无法创建工作区 {}：{error}", current.display()));
            }
        }
        ensure_directory_component(&current)?;
    }
    validate_workspace(path)
}

fn validate_workspace_shape(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("工作区路径不能为空".to_owned());
    }
    if !path.is_absolute() {
        return Err("工作区必须是绝对目录路径".to_owned());
    }
    if path
        .components()
        .any(|component| matches!(component, Component::CurDir | Component::ParentDir))
    {
        return Err("工作区路径不能包含 . 或 ..".to_owned());
    }
    Ok(())
}

fn check_existing_ancestors(path: &Path) -> Result<PathBuf, String> {
    let ancestors = path
        .ancestors()
        .filter(|ancestor| !ancestor.as_os_str().is_empty())
        .collect::<Vec<_>>();
    let mut existing = None;
    for ancestor in ancestors.into_iter().rev() {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if is_link_or_reparse_point(&metadata) {
                    return Err(format!(
                        "工作区路径包含符号链接、目录联接或重解析点：{}",
                        ancestor.display()
                    ));
                }
                if !metadata.is_dir() {
                    return Err(format!(
                        "工作区路径中的组件不是目录：{}",
                        ancestor.display()
                    ));
                }
                ensure_directory_component(ancestor)?;
                existing = Some(ancestor.to_path_buf());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(format!(
                    "无法检查工作区路径组件 {}：{error}",
                    ancestor.display()
                ));
            }
        }
    }
    existing.ok_or_else(|| "无法确认工作区的现有父目录".to_owned())
}

fn ensure_directory_component(path: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("工作区路径组件不可用 {}：{error}", path.display()))?;
    if is_link_or_reparse_point(&metadata) {
        return Err(format!(
            "工作区路径包含符号链接、目录联接或重解析点：{}",
            path.display()
        ));
    }
    if !metadata.is_dir() {
        return Err(format!("工作区路径中的组件不是目录：{}", path.display()));
    }
    let canonical = fs::canonicalize(path)
        .map_err(|error| format!("无法确认工作区路径组件 {}：{error}", path.display()))?;
    if !same_path(path, &canonical) {
        return Err(format!("工作区路径包含别名或跳转：{}", path.display()));
    }
    Ok(())
}

fn is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub fn load(paths: &SettingsPaths) -> LoadState {
    load_from(paths)
}

pub fn save(paths: &SettingsPaths, workspace: &Path) -> Result<Settings, String> {
    save_to(paths, workspace)
}

pub fn invalidate(paths: &SettingsPaths) -> Result<(), String> {
    match fs::remove_file(&paths.file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("无法移除失效的 Relay 设置：{error}")),
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = comparable_path(left);
    let right = comparable_path(right);
    if cfg!(windows) {
        left.eq_ignore_ascii_case(&right)
    } else {
        left == right
    }
}

fn comparable_path(path: &Path) -> String {
    let displayed = display_path(path);
    if cfg!(windows) {
        let text = displayed.to_string_lossy().replace('/', r"\");
        let trimmed = text.trim_end_matches('\\');
        if trimmed.ends_with(':') {
            format!("{trimmed}\\")
        } else {
            trimmed.to_owned()
        }
    } else {
        let text = displayed.to_string_lossy();
        let trimmed = text.trim_end_matches('/');
        if trimmed.is_empty() && text.starts_with('/') {
            "/".to_owned()
        } else {
            trimmed.to_owned()
        }
    }
}

fn display_path(path: &Path) -> PathBuf {
    if !cfg!(windows) {
        return path.to_path_buf();
    }
    let text = path.as_os_str().to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "relay-settings-{}-{}-{}",
                name,
                std::process::id(),
                id
            ));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn paths(root: &Path) -> SettingsPaths {
        SettingsPaths {
            file: root.join("config").join("settings.json"),
        }
    }

    #[test]
    fn first_run_needs_setup_and_save_completion_marker() {
        let dir = TestDir::new("first-run");
        let settings_paths = paths(dir.path());
        assert!(matches!(
            load_from(&settings_paths),
            LoadState::NeedsSetup(_)
        ));
        let workspace = create_workspace(&dir.path().join("documents").join("Relay"))
            .expect("create workspace");
        let saved = save_to(&settings_paths, &workspace).expect("save settings");
        assert_eq!(saved.version, SETTINGS_VERSION);
        assert!(saved.initialized);
        assert_eq!(saved.workspace_path, workspace);
        assert!(matches!(load_from(&settings_paths), LoadState::Ready(_)));
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(&settings_paths.file).expect("read settings"))
                .expect("valid settings JSON");
        assert_eq!(json.as_object().expect("settings object").len(), 3);
        assert!(json.get("api_key").is_none());
    }

    #[test]
    fn initialized_false_and_invalid_json_need_setup() {
        let dir = TestDir::new("invalid-config");
        let workspace = create_workspace(&dir.path().join("workspace")).expect("workspace");
        let settings_paths = paths(dir.path());
        fs::create_dir_all(settings_paths.file.parent().expect("parent")).expect("settings parent");
        fs::write(
            &settings_paths.file,
            format!(
                r#"{{"version":1,"initialized":false,"workspace_path":{}}}"#,
                serde_json::to_string(&workspace).expect("path JSON")
            ),
        )
        .expect("write uninitialized settings");
        assert!(matches!(
            load_from(&settings_paths),
            LoadState::NeedsSetup(_)
        ));
        fs::write(&settings_paths.file, b"not json").expect("write invalid JSON");
        assert!(matches!(
            load_from(&settings_paths),
            LoadState::NeedsSetup(_)
        ));
    }

    #[test]
    fn valid_directory_is_canonical_and_writable() {
        let dir = TestDir::new("valid-directory");
        let workspace = create_workspace(&dir.path().join("Relay")).expect("valid workspace");
        assert!(workspace.is_absolute());
        assert!(workspace.is_dir());
        assert_eq!(fs::read_dir(&workspace).expect("read workspace").count(), 0);
    }

    #[test]
    fn file_path_is_rejected_as_workspace() {
        let dir = TestDir::new("file-path");
        let file = dir.path().join("not-a-directory");
        fs::write(&file, b"file").expect("write file");
        let error = validate_workspace(&file).expect_err("file must fail");
        assert!(error.contains("不是目录"), "{error}");
    }

    #[test]
    fn missing_directory_requires_explicit_creation() {
        let dir = TestDir::new("missing-directory");
        let missing = dir.path().join("missing");
        assert!(validate_workspace(&missing).is_err());
        let created = create_workspace(&missing).expect("create missing workspace");
        assert!(created.is_dir());
    }

    #[test]
    fn relative_and_parent_paths_are_rejected() {
        assert!(validate_workspace(Path::new("relative")).is_err());
        let dir = TestDir::new("parent-components");
        let path = dir.path().join("child").join("..").join("Relay");
        assert!(create_workspace(&path).is_err());
    }

    #[test]
    fn workspace_switch_changes_configured_root() {
        let dir = TestDir::new("workspace-switch");
        let settings_paths = paths(dir.path());
        let first = create_workspace(&dir.path().join("first")).expect("first");
        let second = create_workspace(&dir.path().join("second")).expect("second");
        save_to(&settings_paths, &first).expect("save first");
        save_to(&settings_paths, &second).expect("switch workspace");
        let LoadState::Ready(settings) = load_from(&settings_paths) else {
            panic!("settings should be ready");
        };
        assert_eq!(settings.workspace_path, second);
        assert_ne!(settings.workspace_path, first);
    }

    #[test]
    fn read_and_save_roots_follow_loaded_workspace() {
        let dir = TestDir::new("read-save-root");
        let settings_paths = paths(dir.path());
        let first = create_workspace(&dir.path().join("first")).expect("first workspace");
        let second = create_workspace(&dir.path().join("second")).expect("second workspace");
        fs::write(first.join("note.txt"), b"first root").expect("write first note");
        fs::write(second.join("note.txt"), b"second root").expect("write second note");
        save_to(&settings_paths, &first).expect("save first workspace");
        let LoadState::Ready(first_settings) = load_from(&settings_paths) else {
            panic!("first settings should be ready");
        };
        assert_eq!(
            fs::read(first_settings.workspace_path.join("note.txt")).expect("read first note"),
            b"first root"
        );
        save_to(&settings_paths, &second).expect("switch workspace");
        let LoadState::Ready(second_settings) = load_from(&settings_paths) else {
            panic!("second settings should be ready");
        };
        assert_eq!(
            fs::read(second_settings.workspace_path.join("note.txt")).expect("read second note"),
            b"second root"
        );
        fs::write(
            second_settings.workspace_path.join("saved.txt"),
            b"new root",
        )
        .expect("write under second workspace");
        assert!(second.join("saved.txt").is_file());
        assert!(!first.join("saved.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn ancestor_reparse_point_is_rejected_before_creation() {
        use std::os::windows::fs::symlink_dir;

        let dir = TestDir::new("ancestor-reparse-point");
        let target = dir.path().join("target");
        fs::create_dir(&target).expect("create target directory");
        let link = dir.path().join("link");
        match symlink_dir(&target, &link) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("create directory symlink: {error}"),
        }
        let workspace = link.join("Relay");
        let validate_error = validate_workspace(&workspace).expect_err("ancestor link must fail");
        assert!(
            validate_error.contains("符号链接")
                || validate_error.contains("目录联接")
                || validate_error.contains("重解析点"),
            "{validate_error}"
        );
        let create_error =
            create_workspace(&workspace).expect_err("creation through link must fail");
        assert!(
            create_error.contains("符号链接")
                || create_error.contains("目录联接")
                || create_error.contains("重解析点"),
            "{create_error}"
        );
        assert!(!target.join("Relay").exists());
        let _ = fs::remove_dir(&link);
    }
}
