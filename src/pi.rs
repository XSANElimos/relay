use serde_json::Value;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const SESSION_ID: &str = "relay-manager";
const MAX_JSONL_BYTES: usize = 64 * 1024 * 1024;
const STDERR_TAIL_BYTES: usize = 8 * 1024;
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
const FRESH_DIRECTORY_ATTEMPTS: usize = 16;
const EMBEDDED_RELAY_EXTENSION: &str = include_str!("relay.ts");
const EMBEDDED_MODELS: &str = include_str!("../models.md");
static FRESH_DIRECTORY_SEQUENCE: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

enum PiEvent {
    Record(Value),
    Malformed(String),
    WriteFailed(String),
    Eof,
}

enum FrameRead {
    Line(Vec<u8>),
    TooLong,
    Eof,
}

#[cfg_attr(test, derive(Debug))]
struct PiPaths {
    root: PathBuf,
    sessions: PathBuf,
    workspace: PathBuf,
    extension: PathBuf,
    lock: PathBuf,
}

impl PiPaths {
    fn from_root(root: PathBuf) -> Self {
        let extension = extension_path(&root, EMBEDDED_RELAY_EXTENSION);
        Self {
            sessions: root.join("sessions"),
            workspace: root.join("workspace"),
            extension,
            lock: root.join("pi.lock"),
            root,
        }
    }

    fn from_root_with_workspace(root: PathBuf, workspace: PathBuf) -> Self {
        Self {
            workspace,
            ..Self::from_root(root)
        }
    }

    fn with_chat(mut self, raw: Option<OsString>) -> Result<Self, String> {
        let Some(raw) = raw else {
            return Ok(self);
        };
        const INVALID: &str = "RELAY_CHAT 非法：必须为 1 到 48 字节的 Unicode 文本，仅允许小写 ASCII 字母 a-z、数字 0-9、下划线 _ 和连字符 -";
        let chat = raw.to_str().ok_or_else(|| INVALID.to_owned())?;
        let bytes = chat.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 48
            || !bytes.iter().copied().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
            })
        {
            return Err(INVALID.to_owned());
        }
        self.sessions = self.root.join(format!("sessions-{chat}"));
        Ok(self)
    }
}

fn reserve_fresh_sessions(
    root: &Path,
    fresh_sessions: &mut Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(path) = fresh_sessions.as_ref() {
        let metadata = fs::metadata(path).map_err(|error| {
            format!("已分配的 fresh 会话目录不可用 {}：{error}", path.display())
        })?;
        if !metadata.is_dir() {
            return Err(format!(
                "已分配的 fresh 会话路径不是目录：{}",
                path.display()
            ));
        }
        return Ok(path.clone());
    }

    for _ in 0..FRESH_DIRECTORY_ATTEMPTS {
        let counter = FRESH_DIRECTORY_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| format!("无法取得 fresh 会话目录时间：{error}"))?
            .as_nanos();
        let path = root.join(format!(
            "sessions-fresh-{}.{nanos}-{counter}",
            std::process::id()
        ));
        match fs::create_dir(&path) {
            Ok(()) => {
                *fresh_sessions = Some(path.clone());
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(format!(
                    "无法创建 fresh 会话目录 {}：{error}",
                    path.display()
                ));
            }
        }
    }

    Err(format!(
        "无法分配 fresh 会话目录：连续 {FRESH_DIRECTORY_ATTEMPTS} 次命名冲突"
    ))
}

fn extension_path(root: &Path, embedded: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    embedded.as_bytes().hash(&mut hasher);
    root.join(format!("relay-{:016x}.ts", hasher.finish()))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    JavaScript,
    Executable,
}

struct LaunchCommand {
    program: PathBuf,
    args: Vec<OsString>,
}

pub struct Pi {
    child: Child,
    writer: Option<Sender<Vec<u8>>>,
    events: Receiver<PiEvent>,
    writer_thread: Option<JoinHandle<()>>,
    reader_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    stderr_tail: Arc<Mutex<Vec<u8>>>,
    _lock: Option<File>,
    eof_reported: bool,
}

impl Pi {
    pub fn start(fresh_sessions: &mut Option<PathBuf>, workspace: &Path) -> Result<Self, String> {
        let root = root_from_env(env::var_os("RELAY_HOME"), env::var_os("LOCALAPPDATA"))?;
        let workspace = crate::settings::validate_workspace(workspace)?;
        let raw_chat = env::var_os("RELAY_CHAT");
        let fresh = raw_chat.as_deref() == Some(OsStr::new("fresh"));
        let mut paths = if fresh {
            PiPaths::from_root_with_workspace(root, workspace)
        } else {
            PiPaths::from_root_with_workspace(root, workspace).with_chat(raw_chat)?
        };
        let model = resolve_model(env::var_os("RELAY_MODEL"))?;
        let (entry, kind) = resolve_entry(env::var_os("RELAY_PI"), env::var_os("APPDATA"))?;

        prepare_directories(&paths, !fresh)?;
        let lock = acquire_lock(&paths.lock)?;
        if fresh {
            paths.sessions = reserve_fresh_sessions(&paths.root, fresh_sessions)?;
        }
        let launch = resolve_launch(
            entry,
            kind,
            env::var_os("ProgramFiles"),
            &paths,
            model.as_deref(),
            EMBEDDED_MODELS,
        )?;
        ensure_extension(&paths.extension, EMBEDDED_RELAY_EXTENSION.as_bytes())?;
        spawn_pi(&launch, &paths, lock)
    }

    pub fn send(&mut self, request: Value) -> Result<(), String> {
        let mut line = serde_json::to_vec(&request)
            .map_err(|error| format!("无法序列化 Pi RPC 请求：{error}"))?;
        line.push(b'\n');

        let Some(writer) = self.writer.as_ref() else {
            return Err("Pi 输入通道已关闭".to_owned());
        };
        if writer.send(line).is_err() {
            self.writer.take();
            return Err("Pi 输入通道已关闭".to_owned());
        }
        Ok(())
    }

    pub fn poll(&mut self) -> Option<Result<Value, String>> {
        let event = match self.events.try_recv() {
            Ok(event) => Some(event),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                return if self.eof_reported {
                    None
                } else {
                    Some(Err(self.take_eof_error()))
                };
            }
        };

        match event {
            Some(PiEvent::Record(record)) => Some(Ok(record)),
            Some(PiEvent::Malformed(message)) => Some(Err(message)),
            Some(PiEvent::WriteFailed(message)) => {
                self.writer.take();
                Some(Err(message))
            }
            Some(PiEvent::Eof) => {
                if self.eof_reported {
                    None
                } else {
                    Some(Err(self.take_eof_error()))
                }
            }
            None => {
                let reader_finished = self
                    .reader_thread
                    .as_ref()
                    .is_some_and(JoinHandle::is_finished);
                if reader_finished && !self.eof_reported {
                    Some(Err(self.take_eof_error()))
                } else {
                    None
                }
            }
        }
    }

    fn take_eof_error(&mut self) -> String {
        self.eof_reported = true;
        let status = self.child.try_wait().ok().flatten();
        let stderr = self
            .stderr_tail
            .lock()
            .map(|tail| tail.clone())
            .unwrap_or_default();
        format_disconnect(status, &stderr)
    }
}

impl Drop for Pi {
    fn drop(&mut self) {
        self.writer.take();

        let deadline = Instant::now() + SHUTDOWN_GRACE;
        let mut exited = false;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(20));
                }
                Ok(None) | Err(_) => break,
            }
        }

        if !exited {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();

        for handle in [
            self.writer_thread.take(),
            self.reader_thread.take(),
            self.stderr_thread.take(),
        ]
        .into_iter()
        .flatten()
        {
            let _ = handle.join();
        }
        self._lock.take();
    }
}

fn root_from_env(
    relay_home: Option<OsString>,
    local_app_data: Option<OsString>,
) -> Result<PathBuf, String> {
    if let Some(raw) = relay_home {
        let path = PathBuf::from(raw);
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return Err("RELAY_HOME 必须是非空的绝对路径".to_owned());
        }
        return Ok(path);
    }

    let Some(raw) = local_app_data else {
        return Err("未设置 LOCALAPPDATA，无法确定 Relay 的 Pi 数据目录".to_owned());
    };
    let base = PathBuf::from(raw);
    if !base.is_absolute() {
        return Err("LOCALAPPDATA 不是绝对路径，无法确定 Relay 的 Pi 数据目录".to_owned());
    }
    Ok(base.join("Relay").join("Pi"))
}

fn resolve_model(raw: Option<OsString>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let text = raw
        .to_str()
        .ok_or_else(|| "RELAY_MODEL 必须是有效的 Unicode 文本".to_owned())?;
    if text.is_empty() {
        return Err("RELAY_MODEL 不能为空；格式应为 provider/model".to_owned());
    }
    if text.chars().any(char::is_whitespace) {
        return Err("RELAY_MODEL 不能包含空白字符；格式应为 provider/model".to_owned());
    }
    let Some((provider, model)) = text.split_once('/') else {
        return Err("RELAY_MODEL 格式应为 provider/model".to_owned());
    };
    if provider.is_empty() || model.is_empty() {
        return Err("RELAY_MODEL 的 provider 和 model 都不能为空".to_owned());
    }
    Ok(Some(text.to_owned()))
}

fn resolve_entry(
    relay_pi: Option<OsString>,
    app_data: Option<OsString>,
) -> Result<(PathBuf, EntryKind), String> {
    if let Some(raw) = relay_pi {
        let path = PathBuf::from(raw);
        if path.as_os_str().is_empty() || !path.is_absolute() {
            return Err("RELAY_PI 必须是非空的绝对 .exe 或 .js 路径".to_owned());
        }
        let kind = classify_entry(&path)?;
        require_file(&path, "RELAY_PI 指向的 Pi 入口")?;
        return Ok((path, kind));
    }

    let Some(raw) = app_data else {
        return Err("未设置 APPDATA，无法定位用户级 npm 安装的 Pi".to_owned());
    };
    let base = PathBuf::from(raw);
    if !base.is_absolute() {
        return Err("APPDATA 不是绝对路径，无法定位用户级 npm 安装的 Pi".to_owned());
    }
    let path = base
        .join("npm")
        .join("node_modules")
        .join("@earendil-works")
        .join("pi-coding-agent")
        .join("dist")
        .join("bundle")
        .join("cli.js");
    require_file(&path, "Pi npm 入口")?;
    Ok((path, EntryKind::JavaScript))
}

fn classify_entry(path: &Path) -> Result<EntryKind, String> {
    let extension = path.extension().and_then(OsStr::to_str).unwrap_or("");
    if extension.eq_ignore_ascii_case("exe") {
        Ok(EntryKind::Executable)
    } else if extension.eq_ignore_ascii_case("js") {
        Ok(EntryKind::JavaScript)
    } else {
        Err(format!(
            "RELAY_PI 只接受绝对 .exe 或 .js 路径：{}",
            path.display()
        ))
    }
}

fn require_file(path: &Path, label: &str) -> Result<(), String> {
    if path.is_file() {
        Ok(())
    } else {
        Err(format!("未找到{label}：{}", path.display()))
    }
}

fn resolve_launch(
    entry: PathBuf,
    kind: EntryKind,
    program_files: Option<OsString>,
    paths: &PiPaths,
    model: Option<&str>,
    prompt: &str,
) -> Result<LaunchCommand, String> {
    let pi_args = build_pi_args(paths, model, prompt);
    match kind {
        EntryKind::Executable => Ok(LaunchCommand {
            program: entry,
            args: pi_args,
        }),
        EntryKind::JavaScript => {
            let Some(raw) = program_files else {
                return Err("未设置 ProgramFiles，无法定位 node.exe".to_owned());
            };
            let program_files = PathBuf::from(raw);
            if !program_files.is_absolute() {
                return Err("ProgramFiles 不是绝对路径，无法定位 node.exe".to_owned());
            }
            let node = program_files.join("nodejs").join("node.exe");
            require_file(&node, " node.exe")?;
            let mut args = Vec::with_capacity(pi_args.len() + 1);
            args.push(entry.into_os_string());
            args.extend(pi_args);
            Ok(LaunchCommand {
                program: node,
                args,
            })
        }
    }
}

fn build_pi_args(paths: &PiPaths, model: Option<&str>, prompt: &str) -> Vec<OsString> {
    let mut args = vec![
        "--mode".into(),
        "rpc".into(),
        "--session-id".into(),
        SESSION_ID.into(),
        "--session-dir".into(),
        paths.sessions.as_os_str().to_owned(),
        "--no-extensions".into(),
        "-e".into(),
        paths.extension.as_os_str().to_owned(),
        "--no-mcp".into(),
        "--no-skills".into(),
        "--no-context-files".into(),
        "--no-approve".into(),
        "--no-prompt-templates".into(),
        "--tools".into(),
        "relay_suggest,relay_wake,relay_present,relay_read,relay_save".into(),
        "--system-prompt".into(),
        prompt.into(),
        "--offline".into(),
    ];
    if let Some(model) = model {
        args.push("--model".into());
        args.push(model.into());
    }
    args
}

fn prepare_directories(paths: &PiPaths, prepare_sessions: bool) -> Result<(), String> {
    fs::create_dir_all(&paths.root)
        .map_err(|error| format!("无法创建 Pi 数据目录 {}：{error}", paths.root.display()))?;
    if prepare_sessions {
        fs::create_dir_all(&paths.sessions).map_err(|error| {
            format!("无法创建 Pi 会话目录 {}：{error}", paths.sessions.display())
        })?;
    }
    Ok(())
}

fn acquire_lock(path: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
        .map_err(|error| format!("无法打开 Pi 独占锁文件 {}：{error}", path.display()))?;
    file.try_lock().map_err(|error| {
        format!(
            "无法取得 Pi 独占锁 {}，可能已有另一个 Relay 使用同一会话目录：{error}",
            path.display()
        )
    })?;
    Ok(file)
}

fn ensure_extension(path: &Path, embedded: &[u8]) -> Result<(), String> {
    match fs::read(path) {
        Ok(existing) => compare_extension(path, embedded, &existing),
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let mut file = match OpenOptions::new().create_new(true).write(true).open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                    let existing = fs::read(path).map_err(|read_error| {
                        format!("无法读取 Pi 扩展 {}：{read_error}", path.display())
                    })?;
                    return compare_extension(path, embedded, &existing);
                }
                Err(error) => {
                    return Err(format!("无法创建 Pi 扩展 {}：{error}", path.display()));
                }
            };

            let write_result = file.write_all(embedded).and_then(|_| file.flush());
            drop(file);
            if let Err(error) = write_result {
                let cleanup = fs::remove_file(path);
                return Err(if cleanup.is_ok() {
                    format!("无法写入 Pi 扩展 {}：{error}", path.display())
                } else {
                    format!(
                        "无法写入 Pi 扩展 {}：{error}；未完成文件也未能清理",
                        path.display()
                    )
                });
            }
            Ok(())
        }
        Err(error) => Err(format!("无法读取 Pi 扩展 {}：{error}", path.display())),
    }
}

fn compare_extension(path: &Path, embedded: &[u8], existing: &[u8]) -> Result<(), String> {
    if existing == embedded {
        Ok(())
    } else {
        Err(format!(
            "Pi 扩展文件已存在且与内嵌版本不同：{}。为避免覆盖陌生内容，Relay 未修改它",
            path.display()
        ))
    }
}

fn spawn_pi(launch: &LaunchCommand, paths: &PiPaths, lock: File) -> Result<Pi, String> {
    let mut command = Command::new(&launch.program);
    command
        .args(&launch.args)
        .current_dir(&paths.workspace)
        .env("RELAY_HOME", &paths.root)
        .env("RELAY_WORKSPACE", &paths.workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let mut child = command.spawn().map_err(|error| {
        format!(
            "无法启动 Pi（{}）：{error}。请检查 Node.js、Pi 安装及入口路径",
            launch.program.display()
        )
    })?;

    let Some(stdin) = child.stdin.take() else {
        terminate_child(&mut child);
        return Err("Pi 子进程没有可用的 stdin 管道".to_owned());
    };
    let Some(stdout) = child.stdout.take() else {
        terminate_child(&mut child);
        return Err("Pi 子进程没有可用的 stdout 管道".to_owned());
    };
    let Some(stderr) = child.stderr.take() else {
        terminate_child(&mut child);
        return Err("Pi 子进程没有可用的 stderr 管道".to_owned());
    };

    let (event_tx, event_rx) = mpsc::channel();
    let (writer_tx, writer_rx) = mpsc::channel();
    let stderr_tail = Arc::new(Mutex::new(Vec::new()));

    let writer_events = event_tx.clone();
    let writer_thread = match thread::Builder::new()
        .name("relay-pi-writer".to_owned())
        .spawn(move || writer_loop(stdin, writer_rx, writer_events))
    {
        Ok(handle) => handle,
        Err(error) => {
            drop(writer_tx);
            terminate_child(&mut child);
            return Err(format!("无法启动 Pi 写入线程：{error}"));
        }
    };

    let reader_events = event_tx.clone();
    let reader_thread = match thread::Builder::new()
        .name("relay-pi-reader".to_owned())
        .spawn(move || reader_loop(stdout, reader_events))
    {
        Ok(handle) => handle,
        Err(error) => {
            drop(writer_tx);
            terminate_child(&mut child);
            let _ = writer_thread.join();
            return Err(format!("无法启动 Pi 读取线程：{error}"));
        }
    };

    let stderr_sink = Arc::clone(&stderr_tail);
    let stderr_thread = match thread::Builder::new()
        .name("relay-pi-stderr".to_owned())
        .spawn(move || stderr_loop(stderr, stderr_sink))
    {
        Ok(handle) => handle,
        Err(error) => {
            drop(writer_tx);
            terminate_child(&mut child);
            let _ = writer_thread.join();
            let _ = reader_thread.join();
            return Err(format!("无法启动 Pi 诊断线程：{error}"));
        }
    };

    Ok(Pi {
        child,
        writer: Some(writer_tx),
        events: event_rx,
        writer_thread: Some(writer_thread),
        reader_thread: Some(reader_thread),
        stderr_thread: Some(stderr_thread),
        stderr_tail,
        _lock: Some(lock),
        eof_reported: false,
    })
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn writer_loop(mut stdin: ChildStdin, writer_rx: Receiver<Vec<u8>>, events: Sender<PiEvent>) {
    while let Ok(line) = writer_rx.recv() {
        let result = stdin.write_all(&line).and_then(|_| stdin.flush());
        if let Err(error) = result {
            let _ = events.send(PiEvent::WriteFailed(format!(
                "写入 Pi 进程失败（{}）",
                error.kind()
            )));
            break;
        }
    }
}

fn reader_loop(stdout: ChildStdout, events: Sender<PiEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_bounded_line(&mut reader, MAX_JSONL_BYTES) {
            Ok(FrameRead::Line(line)) => match parse_record(&line) {
                Ok(record) => {
                    if events.send(PiEvent::Record(record)).is_err() {
                        break;
                    }
                }
                Err(message) => {
                    if events.send(PiEvent::Malformed(message)).is_err() {
                        break;
                    }
                }
            },
            Ok(FrameRead::TooLong) => {
                let message = format!(
                    "Pi RPC 返回了超过 {} MiB 的 JSONL 单行记录",
                    MAX_JSONL_BYTES / (1024 * 1024)
                );
                if events.send(PiEvent::Malformed(message)).is_err() {
                    break;
                }
            }
            Ok(FrameRead::Eof) => {
                let _ = events.send(PiEvent::Eof);
                break;
            }
            Err(error) => {
                let _ = events.send(PiEvent::Malformed(format!(
                    "读取 Pi RPC 输出失败（{}）",
                    error.kind()
                )));
                break;
            }
        }
    }
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<FrameRead> {
    let mut line = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok(if too_long {
                FrameRead::TooLong
            } else if line.is_empty() {
                FrameRead::Eof
            } else {
                FrameRead::Line(line)
            });
        }

        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            let content_len = newline;
            let exceeds = line.len().saturating_add(content_len) > limit;
            if !too_long && !exceeds {
                line.extend_from_slice(&available[..content_len]);
            } else {
                too_long = true;
            }
            reader.consume(newline + 1);
            return Ok(if too_long {
                FrameRead::TooLong
            } else {
                FrameRead::Line(line)
            });
        }

        let available_len = available.len();
        let exceeds = line.len().saturating_add(available_len) > limit;
        if !too_long && !exceeds {
            line.extend_from_slice(available);
        } else {
            too_long = true;
            line.clear();
        }
        reader.consume(available_len);
    }
}

fn parse_record(line: &[u8]) -> Result<Value, String> {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.iter().all(u8::is_ascii_whitespace) {
        return Err("Pi RPC 返回了空 JSONL 记录".to_owned());
    }
    let value: Value = serde_json::from_slice(line).map_err(|error| {
        format!(
            "Pi RPC 返回了无法解析的 JSONL（{} 字节）：{error}",
            line.len()
        )
    })?;
    if !value.is_object() {
        return Err("Pi RPC 返回的 JSONL 记录不是对象".to_owned());
    }
    Ok(value)
}

fn stderr_loop(mut stderr: ChildStderr, tail: Arc<Mutex<Vec<u8>>>) {
    let mut chunk = [0u8; 2048];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(count) => {
                let Ok(mut stored) = tail.lock() else {
                    break;
                };
                stored.extend_from_slice(&chunk[..count]);
                if stored.len() > STDERR_TAIL_BYTES {
                    let remove = stored.len() - STDERR_TAIL_BYTES;
                    stored.drain(..remove);
                }
            }
        }
    }
}

fn format_disconnect(status: Option<ExitStatus>, raw_stderr: &[u8]) -> String {
    let mut message = "Pi RPC 进程已断开（stdout EOF）".to_owned();
    if let Some(status) = status {
        if let Some(code) = status.code() {
            message.push_str(&format!("，退出码 {code}"));
        } else {
            message.push_str(&format!("，{status}"));
        }
    }

    let diagnostic = sanitize_diagnostics(raw_stderr);
    if !diagnostic.is_empty() {
        message.push_str("\nPi 诊断：\n");
        message.push_str(&diagnostic);
    }
    if diagnostic
        .to_ascii_lowercase()
        .contains("no models available")
    {
        message.push_str(
            "\n未检测到可用模型。请在 Pi 中配置模型与认证后重连。RELAY_MODEL 是可选覆盖项，不是必填项。如修改了环境变量，请重开 Relay。",
        );
    }
    message
}

fn sanitize_diagnostics(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut lines = VecDeque::new();
    let mut previous = String::new();

    for raw_line in text.lines() {
        let cleaned: String = raw_line
            .chars()
            .map(|character| {
                if character == '\t' || !character.is_control() {
                    character
                } else {
                    ' '
                }
            })
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        let safe_line = if looks_sensitive(trimmed) {
            "[诊断包含可能的凭据字段，内容已隐藏]".to_owned()
        } else {
            truncate_chars(trimmed, 500)
        };
        if safe_line == previous {
            continue;
        }
        previous.clone_from(&safe_line);
        lines.push_back(safe_line);
        if lines.len() > 12 {
            lines.pop_front();
        }
    }
    lines.into_iter().collect::<Vec<_>>().join("\n")
}

fn looks_sensitive(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    const MARKERS: [&str; 18] = [
        "authorization:",
        "proxy-authorization:",
        "bearer ",
        "api_key=",
        "api-key=",
        "apikey=",
        "access_token=",
        "refresh_token=",
        "client_secret=",
        "password=",
        "secret=",
        "\"api_key\":",
        "\"api-key\":",
        "\"apikey\":",
        "\"access_token\":",
        "\"refresh_token\":",
        "\"authorization\":",
        "\"password\":",
    ];
    if MARKERS.iter().any(|marker| lower.contains(marker)) {
        return true;
    }
    if lower.contains("sk-") || lower.contains("sk_") || lower.contains("ghp_") {
        return true;
    }
    if lower.contains("xoxb-") || lower.contains("github_pat_") {
        return true;
    }
    if lower.contains("://")
        && lower.split_once("://").is_some_and(|(_, rest)| {
            rest.split('/')
                .next()
                .is_some_and(|authority| authority.contains('@'))
        })
    {
        return true;
    }
    false
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        text.to_owned()
    } else {
        let mut shortened: String = text.chars().take(limit).collect();
        shortened.push('…');
        shortened
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "relay-pi-test-{}-{}-{}",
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

    fn arg_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn root_uses_local_app_data_by_default() {
        let root = root_from_env(None, Some(OsString::from(r"C:\Users\tester\AppData\Local")))
            .expect("default root");
        assert_eq!(
            root,
            PathBuf::from(r"C:\Users\tester\AppData\Local\Relay\Pi")
        );
    }

    #[test]
    fn root_accepts_absolute_relay_home() {
        let root = root_from_env(
            Some(OsString::from(r"D:\RelayData")),
            Some(OsString::from(r"C:\Users\tester\AppData\Local")),
        )
        .expect("override root");
        assert_eq!(root, PathBuf::from(r"D:\RelayData"));
    }

    #[test]
    fn root_rejects_relative_or_missing_local_app_data() {
        assert!(
            root_from_env(
                Some(OsString::from(r"relative\relay")),
                Some(OsString::from(r"C:\Users\tester\AppData\Local")),
            )
            .is_err()
        );
        assert!(root_from_env(None, None).is_err());
        assert!(root_from_env(None, Some(OsString::from(r"relative"))).is_err());
    }

    #[test]
    fn chat_defaults_and_selects_sibling_sessions_directories() {
        let root = PathBuf::from(r"D:\Relay Home");
        let default_paths = PiPaths::from_root(root.clone())
            .with_chat(None)
            .expect("default chat");
        assert_eq!(default_paths.sessions, root.join("sessions"));

        let first = PiPaths::from_root(root.clone())
            .with_chat(Some(OsString::from("work-01_a")))
            .expect("valid chat");
        let second = PiPaths::from_root(root.clone())
            .with_chat(Some(OsString::from("work-01_b")))
            .expect("second valid chat");

        assert_eq!(first.sessions, root.join("sessions-work-01_a"));
        assert_eq!(second.sessions, root.join("sessions-work-01_b"));
        assert_eq!(first.sessions.parent(), Some(root.as_path()));
        assert_eq!(second.sessions.parent(), Some(root.as_path()));
        assert_ne!(first.sessions, second.sessions);
        assert_ne!(first.sessions, default_paths.sessions);
        assert_eq!(first.root, default_paths.root);
        assert_eq!(first.workspace, default_paths.workspace);
        assert_eq!(first.extension, default_paths.extension);
        assert_eq!(first.lock, default_paths.lock);
    }

    #[test]
    fn chat_accepts_allowed_minimum_and_maximum_lengths() {
        let root = PathBuf::from(r"D:\Relay Home");
        let minimum = PiPaths::from_root(root.clone())
            .with_chat(Some(OsString::from("a")))
            .expect("minimum chat");
        assert_eq!(minimum.sessions, root.join("sessions-a"));

        let maximum = "z9_-".repeat(12);
        assert_eq!(maximum.len(), 48);
        let paths = PiPaths::from_root(root.clone())
            .with_chat(Some(OsString::from(maximum.clone())))
            .expect("maximum chat");
        assert_eq!(paths.sessions, root.join(format!("sessions-{maximum}")));
    }

    #[test]
    fn fresh_sessions_allocate_unique_directories_and_reuse_the_manager_slot() {
        let root = TestDir::new("fresh-session-slot");
        let mut first_slot = None;
        let first =
            reserve_fresh_sessions(root.path(), &mut first_slot).expect("first fresh sessions");
        assert_eq!(first_slot.as_ref(), Some(&first));
        assert_eq!(first.parent(), Some(root.path()));
        let first_name = first
            .file_name()
            .and_then(OsStr::to_str)
            .expect("fresh name");
        assert!(first_name.starts_with(&format!("sessions-fresh-{}.", std::process::id())));

        let reused =
            reserve_fresh_sessions(root.path(), &mut first_slot).expect("reuse fresh sessions");
        assert_eq!(reused, first);

        let mut second_slot = None;
        let second =
            reserve_fresh_sessions(root.path(), &mut second_slot).expect("second fresh sessions");
        assert_ne!(second, first);
        assert_eq!(second.parent(), Some(root.path()));

        fs::remove_dir(&first).expect("remove allocated fresh sessions");
        let error = reserve_fresh_sessions(root.path(), &mut first_slot)
            .expect_err("missing allocated fresh sessions must not be replaced");
        assert!(error.contains("已分配的 fresh 会话目录不可用"), "{error}");
    }

    #[test]
    fn fresh_sessions_preserve_legacy_sessions_fresh_directory() {
        let root = TestDir::new("fresh-session-legacy");
        let legacy = root.path().join("sessions-fresh");
        fs::create_dir(&legacy).expect("create legacy sessions-fresh");
        fs::write(legacy.join("marker.txt"), b"keep").expect("write legacy marker");

        let mut slot = None;
        let allocated =
            reserve_fresh_sessions(root.path(), &mut slot).expect("allocate fresh sessions");
        assert_ne!(allocated, legacy);
        assert_eq!(
            fs::read(legacy.join("marker.txt")).expect("read legacy marker"),
            b"keep"
        );
    }

    #[test]
    fn chat_rejects_invalid_values_with_reusable_rules() {
        let root = PathBuf::from(r"D:\Relay Home");
        let overlong = "a".repeat(49);
        let invalid = [
            "",
            "../",
            r"C:\Relay",
            "/absolute",
            "chat:name",
            "UpperCase",
            "非ASCII",
            overlong.as_str(),
        ];
        for raw in invalid {
            let error = PiPaths::from_root(root.clone())
                .with_chat(Some(OsString::from(raw)))
                .expect_err("invalid chat");
            assert!(error.contains("RELAY_CHAT"), "{raw:?}: {error}");
            assert!(error.contains("1 到 48 字节"), "{raw:?}: {error}");
            assert!(error.contains("a-z"), "{raw:?}: {error}");
            assert!(error.contains("0-9"), "{raw:?}: {error}");
            assert!(error.contains('_'), "{raw:?}: {error}");
            assert!(error.contains('-'), "{raw:?}: {error}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn chat_rejects_non_unicode_value() {
        use std::os::windows::ffi::OsStringExt;

        let raw = OsString::from_wide(&[0xd800]);
        let error = PiPaths::from_root(PathBuf::from(r"D:\Relay Home"))
            .with_chat(Some(raw))
            .expect_err("non-Unicode chat");
        assert!(error.contains("RELAY_CHAT"));
        assert!(error.contains("a-z"));
        assert!(error.contains("0-9"));
        assert!(error.contains('_'));
        assert!(error.contains('-'));
    }

    #[test]
    fn model_is_optional_and_requires_provider_and_model() {
        assert_eq!(resolve_model(None).expect("no model"), None);
        assert_eq!(
            resolve_model(Some(OsString::from("openai/gpt-test"))).expect("valid model"),
            Some("openai/gpt-test".to_owned())
        );
        assert_eq!(
            resolve_model(Some(OsString::from("openrouter/vendor/model")))
                .expect("model id may contain slash"),
            Some("openrouter/vendor/model".to_owned())
        );
        assert!(resolve_model(Some(OsString::from("missing-slash"))).is_err());
        assert!(resolve_model(Some(OsString::from("/model"))).is_err());
        assert!(resolve_model(Some(OsString::from("provider/"))).is_err());
        assert!(resolve_model(Some(OsString::from(" provider/model"))).is_err());
        assert!(resolve_model(Some(OsString::from(""))).is_err());
    }

    #[test]
    fn custom_workspace_changes_pi_cwd_and_shared_paths() {
        let root = PathBuf::from(r"D:\Relay Home");
        let workspace = PathBuf::from(r"D:\Documents\Relay Work");
        let paths = PiPaths::from_root_with_workspace(root.clone(), workspace.clone());
        assert_eq!(paths.root, root);
        assert_eq!(paths.sessions, root.join("sessions"));
        assert_eq!(paths.workspace, workspace);
        assert_eq!(paths.lock, root.join("pi.lock"));
    }

    #[test]
    fn args_match_the_expected_rpc_contract() {
        let paths = PiPaths::from_root(PathBuf::from(r"D:\Relay Home"));
        let expected_extension =
            extension_path(Path::new(r"D:\Relay Home"), EMBEDDED_RELAY_EXTENSION);
        let expected_extension = expected_extension
            .to_str()
            .expect("expected extension path should be UTF-8");
        let args = arg_strings(&build_pi_args(
            &paths,
            Some("provider/model"),
            "embedded models",
        ));
        let expected = [
            "--mode",
            "rpc",
            "--session-id",
            "relay-manager",
            "--session-dir",
            r"D:\Relay Home\sessions",
            "--no-extensions",
            "-e",
            expected_extension,
            "--no-mcp",
            "--no-skills",
            "--no-context-files",
            "--no-approve",
            "--no-prompt-templates",
            "--tools",
            "relay_suggest,relay_wake,relay_present,relay_read,relay_save",
            "--system-prompt",
            "embedded models",
            "--offline",
            "--model",
            "provider/model",
        ];
        assert_eq!(args, expected);
    }

    #[test]
    fn embedded_management_prompt_is_passed_as_the_system_prompt() {
        let paths = PiPaths::from_root(PathBuf::from(r"D:\Relay Home"));
        let args = arg_strings(&build_pi_args(&paths, None, EMBEDDED_MODELS));
        let prompt_index = args
            .iter()
            .position(|value| value == "--system-prompt")
            .expect("system prompt flag");
        assert_eq!(args[prompt_index + 1], EMBEDDED_MODELS);
        assert!(EMBEDDED_MODELS.contains("你是用户在 Relay 里的长期私人助理"));
        assert!(EMBEDDED_MODELS.contains("替用户记好待办、安排事情、适时出主意"));
        assert!(EMBEDDED_MODELS.contains("新对话没有旧聊天，同一工作区的资料仍可查阅"));
        assert!(!EMBEDDED_MODELS.contains("请保存"));
        assert!(!EMBEDDED_MODELS.contains("请复盘"));
        assert!(!EMBEDDED_MODELS.contains("请自我改进"));
        assert!(!EMBEDDED_MODELS.contains("请了解用户"));
    }

    #[test]
    fn extension_name_is_content_marked_and_old_versions_coexist() {
        let dir = TestDir::new("content-marked-extension");
        let old_extension = dir.path().join("relay.ts");
        fs::write(&old_extension, b"old version").expect("write old extension");

        let first = extension_path(dir.path(), "first embedded extension");
        let second = extension_path(dir.path(), "second embedded extension");
        assert_ne!(first, second);
        let first_name = first
            .file_name()
            .and_then(OsStr::to_str)
            .expect("first name");
        assert!(first_name.starts_with("relay-"));
        assert!(first_name.ends_with(".ts"));
        assert_eq!(first_name.len(), "relay-".len() + 16 + ".ts".len());

        ensure_extension(&first, b"first embedded extension").expect("write first version");
        ensure_extension(&second, b"second embedded extension").expect("write second version");
        assert_eq!(
            fs::read(&old_extension).expect("old version remains"),
            b"old version"
        );
        assert_eq!(
            fs::read(&first).expect("first version remains"),
            b"first embedded extension"
        );
        assert_eq!(
            fs::read(&second).expect("second version remains"),
            b"second embedded extension"
        );
    }

    #[test]
    fn relay_pi_rejects_relative_and_non_exe_or_js_paths() {
        let relative = resolve_entry(Some(OsString::from(r"bin\pi.exe")), None);
        assert!(relative.is_err());

        let dir = TestDir::new("entry-kind");
        let command = dir.path().join("pi.cmd");
        fs::write(&command, b"not executable").expect("write command");
        let rejected = resolve_entry(Some(command.into_os_string()), None);
        assert!(rejected.is_err());
    }

    #[test]
    fn launch_uses_node_for_js_and_direct_exe_without_node() {
        let dir = TestDir::new("launch");
        let program_files = dir.path().join("Program Files");
        fs::create_dir_all(program_files.join("nodejs")).expect("create node directory");
        let node = program_files.join("nodejs").join("node.exe");
        fs::write(&node, b"node").expect("write node placeholder");
        let entry = dir.path().join("cli.js");
        fs::write(&entry, b"pi").expect("write entry placeholder");
        let paths = PiPaths::from_root(dir.path().join("root"));

        let (resolved, kind) =
            resolve_entry(Some(entry.clone().into_os_string()), None).expect("resolve js");
        assert_eq!(kind, EntryKind::JavaScript);
        let launch = resolve_launch(
            resolved,
            kind,
            Some(program_files.clone().into_os_string()),
            &paths,
            None,
            "prompt",
        )
        .expect("js launch");
        assert_eq!(launch.program, node);
        assert_eq!(launch.args.first(), Some(&entry.into_os_string()));

        let executable = dir.path().join("pi.exe");
        fs::write(&executable, b"exe").expect("write exe placeholder");
        let (resolved, kind) =
            resolve_entry(Some(executable.clone().into_os_string()), None).expect("resolve exe");
        assert_eq!(kind, EntryKind::Executable);
        let launch =
            resolve_launch(resolved, kind, None, &paths, None, "prompt").expect("exe launch");
        assert_eq!(launch.program, executable);
        assert_eq!(
            launch.args.first().and_then(|arg| arg.to_str()),
            Some("--mode")
        );
    }

    #[test]
    fn default_entry_is_located_under_app_data() {
        let dir = TestDir::new("default-entry");
        let app_data = dir.path().join("Roaming");
        let entry = app_data
            .join("npm")
            .join("node_modules")
            .join("@earendil-works")
            .join("pi-coding-agent")
            .join("dist")
            .join("bundle")
            .join("cli.js");
        fs::create_dir_all(entry.parent().expect("entry parent")).expect("create entry dirs");
        fs::write(&entry, b"pi").expect("write entry placeholder");

        let (resolved, kind) =
            resolve_entry(None, Some(app_data.into_os_string())).expect("default entry");
        assert_eq!(resolved, entry);
        assert_eq!(kind, EntryKind::JavaScript);
    }

    #[test]
    fn extension_is_created_once_and_foreign_content_is_preserved() {
        let dir = TestDir::new("extension");
        let extension = dir.path().join("relay.ts");
        ensure_extension(&extension, b"embedded").expect("create extension");
        assert_eq!(fs::read(&extension).expect("read extension"), b"embedded");
        ensure_extension(&extension, b"embedded").expect("unchanged extension");

        fs::write(&extension, b"foreign").expect("write foreign extension");
        let error = ensure_extension(&extension, b"embedded").expect_err("do not overwrite");
        assert!(error.contains("未修改"));
        assert_eq!(fs::read(&extension).expect("foreign remains"), b"foreign");
    }

    #[test]
    fn exclusive_lock_rejects_second_owner_and_releases_on_drop() {
        let dir = TestDir::new("lock");
        let path = dir.path().join("pi.lock");
        let first = acquire_lock(&path).expect("first lock");
        assert!(acquire_lock(&path).is_err());
        drop(first);
        acquire_lock(&path).expect("released lock");
    }

    #[test]
    fn bounded_reader_handles_lines_limits_and_eof() {
        let mut input = Cursor::new(b"one\r\ntwo\n".to_vec());
        let mut reader = BufReader::new(&mut input);
        assert!(matches!(
            read_bounded_line(&mut reader, 16).expect("first line"),
            FrameRead::Line(line) if line == b"one\r"
        ));
        assert!(matches!(
            read_bounded_line(&mut reader, 16).expect("second line"),
            FrameRead::Line(line) if line == b"two"
        ));
        assert!(matches!(
            read_bounded_line(&mut reader, 16).expect("eof"),
            FrameRead::Eof
        ));

        let mut oversized = BufReader::new(Cursor::new(b"123456789\nnext\n".to_vec()));
        assert!(matches!(
            read_bounded_line(&mut oversized, 4).expect("oversized"),
            FrameRead::TooLong
        ));
        assert!(matches!(
            read_bounded_line(&mut oversized, 4).expect("next after oversized"),
            FrameRead::Line(line) if line == b"next"
        ));
    }

    #[test]
    fn malformed_json_is_readable_without_echoing_untrusted_content() {
        let error = parse_record(b"{not-json-sk-secret").expect_err("malformed");
        assert!(error.contains("无法解析"));
        assert!(!error.contains("sk-secret"));
        assert!(parse_record(b"[]").expect_err("array").contains("不是对象"));
        assert!(
            parse_record(b"  \r")
                .expect_err("blank")
                .contains("空 JSONL")
        );
        assert!(parse_record(b"{\"type\":\"event\"}\r").is_ok());
    }

    #[test]
    fn stderr_is_bounded_sanitized_and_keeps_useful_diagnostics() {
        let raw = b"Warning: No models available. Use /login\nAuthorization: Bearer sk-secret\nOPENAI_API_KEY=sk-secret\nhttps://user:pass@example.test/path\n";
        let sanitized = sanitize_diagnostics(raw);
        assert!(sanitized.contains("No models available"));
        assert!(!sanitized.contains("sk-secret"));
        assert!(!sanitized.contains("user:pass"));
        assert!(sanitized.contains("内容已隐藏"));

        let disconnect = format_disconnect(None, raw);
        assert!(disconnect.contains("stdout EOF"));
        assert!(disconnect.contains("在 Pi 中配置模型与认证后重连"));
        assert!(disconnect.contains("RELAY_MODEL 是可选覆盖项"));
        assert!(disconnect.contains("不是必填项"));
        assert!(disconnect.contains("修改了环境变量，请重开 Relay"));
        assert!(!disconnect.contains("sk-secret"));
    }
}
