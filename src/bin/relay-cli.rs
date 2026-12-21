#[path = "../manager.rs"]
mod manager;
#[path = "../pi.rs"]
mod pi;
#[path = "../presentation.rs"]
mod presentation;
#[path = "../settings.rs"]
#[allow(dead_code)]
mod settings;

use manager::Manager;
use serde_json::{Map, Value, json};
use settings::SettingsPaths;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

const IDLE_TICK: Duration = Duration::from_millis(60);
const MAX_INPUT_BYTES: usize = 1024 * 1024;

enum Command {
    Send(String),
    Stop,
    Reconnect,
    AllowOnce,
    CancelWake,
    Snapshot,
    Quit,
}

impl Command {
    fn op(&self) -> &'static str {
        match self {
            Self::Send(_) => "send",
            Self::Stop => "stop",
            Self::Reconnect => "reconnect",
            Self::AllowOnce => "allow_once",
            Self::CancelWake => "cancel_wake",
            Self::Snapshot => "snapshot",
            Self::Quit => "quit",
        }
    }
}

enum InputEvent {
    Command(Command),
    Error(&'static str),
    Closed,
}

enum Outcome {
    Accepted { force_snapshot: bool },
    Rejected(&'static str),
    Quit,
}

fn main() {
    let (sender, receiver) = mpsc::channel();
    let _input_thread = thread::spawn(move || read_input(sender));
    let settings_paths = match SettingsPaths::from_environment() {
        Ok(paths) => paths,
        Err(error) => {
            let mut output = BufWriter::new(io::stdout().lock());
            let _ = write_json_line(&mut output, &response(None, Err(error.as_str())));
            return;
        }
    };
    let workspace = match settings::load(&settings_paths) {
        settings::LoadState::Ready(settings) => {
            match settings::validate_workspace(&settings.workspace_path) {
                Ok(workspace) => workspace,
                Err(error) => {
                    let mut output = BufWriter::new(io::stdout().lock());
                    let _ = write_json_line(&mut output, &response(None, Err(error.as_str())));
                    return;
                }
            }
        }
        settings::LoadState::NeedsSetup(message) => {
            let mut output = BufWriter::new(io::stdout().lock());
            let _ = write_json_line(&mut output, &response(None, Err(message.as_str())));
            return;
        }
    };
    let mut manager = match Manager::with_workspace(workspace) {
        Ok(manager) => manager,
        Err(error) => {
            let mut output = BufWriter::new(io::stdout().lock());
            let _ = write_json_line(&mut output, &response(None, Err(error.as_str())));
            return;
        }
    };
    let stdout = io::stdout();
    let mut output = BufWriter::new(stdout.lock());

    let mut last_snapshot = None;
    if !emit_snapshot_if_changed(&mut output, &manager, &mut last_snapshot, true) {
        return;
    }

    let mut next_tick = Instant::now() + IDLE_TICK;
    loop {
        let now = Instant::now();
        if now >= next_tick {
            manager.tick();
            next_tick = now + IDLE_TICK;
            if !emit_snapshot_if_changed(&mut output, &manager, &mut last_snapshot, false) {
                break;
            }
        }

        let wait = next_tick.saturating_duration_since(Instant::now());
        let event = match receiver.recv_timeout(wait) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => InputEvent::Closed,
        };

        match event {
            InputEvent::Closed => break,
            InputEvent::Error(message) => {
                if !write_json_line(&mut output, &response(None, Err(message))) {
                    break;
                }
            }
            InputEvent::Command(command) => {
                let op = command.op();
                match execute_command(&mut manager, command) {
                    Outcome::Accepted { force_snapshot } => {
                        if !write_json_line(&mut output, &response(Some(op), Ok(()))) {
                            break;
                        }
                        if !emit_snapshot_if_changed(
                            &mut output,
                            &manager,
                            &mut last_snapshot,
                            force_snapshot,
                        ) {
                            break;
                        }
                    }
                    Outcome::Rejected(message) => {
                        if !write_json_line(&mut output, &response(Some(op), Err(message))) {
                            break;
                        }
                    }
                    Outcome::Quit => {
                        let _ = write_json_line(&mut output, &response(Some(op), Ok(())));
                        break;
                    }
                }
            }
        }
    }
}

fn execute_command(manager: &mut Manager, command: Command) -> Outcome {
    match command {
        Command::Send(text) => {
            if manager.submit(&text) {
                Outcome::Accepted {
                    force_snapshot: false,
                }
            } else {
                Outcome::Rejected("发送未被接受，当前不可发送或输入无效")
            }
        }
        Command::Stop => {
            if manager.view().busy {
                manager.stop();
                Outcome::Accepted {
                    force_snapshot: false,
                }
            } else {
                Outcome::Rejected("当前没有可停止的运行中任务")
            }
        }
        Command::Reconnect => {
            manager.reconnect();
            Outcome::Accepted {
                force_snapshot: false,
            }
        }
        Command::AllowOnce => {
            if manager.view().can_allow {
                manager.allow_wake();
                Outcome::Accepted {
                    force_snapshot: false,
                }
            } else {
                Outcome::Rejected("当前没有可允许的一次性唤醒预约")
            }
        }
        Command::CancelWake => {
            if manager.view().can_cancel {
                manager.cancel_wake();
                Outcome::Accepted {
                    force_snapshot: false,
                }
            } else {
                Outcome::Rejected("当前没有可取消的唤醒预约")
            }
        }
        Command::Snapshot => Outcome::Accepted {
            force_snapshot: true,
        },
        Command::Quit => Outcome::Quit,
    }
}

fn response(op: Option<&str>, result: Result<(), &str>) -> Value {
    let mut object = Map::new();
    object.insert("type".to_owned(), Value::String("response".to_owned()));
    object.insert(
        "op".to_owned(),
        op.map_or(Value::Null, |value| Value::String(value.to_owned())),
    );
    object.insert("ok".to_owned(), Value::Bool(result.is_ok()));
    if let Err(message) = result {
        object.insert("error".to_owned(), Value::String(message.to_owned()));
    }
    Value::Object(object)
}

fn snapshot(manager: &Manager) -> Value {
    let view = manager.view();
    json!({
        "type": "snapshot",
        "status": view.status,
        "history": view.history,
        "notices": view.notices,
        "wake": view.wake,
        "busy": view.busy,
        "ready": view.ready,
        "disconnected": view.disconnected,
        "can_allow": view.can_allow,
        "can_cancel": view.can_cancel,
        "presentation": manager.presentation(),
        "proposals": manager.proposals(),
    })
}

fn emit_snapshot_if_changed(
    output: &mut impl Write,
    manager: &Manager,
    last_snapshot: &mut Option<Value>,
    force: bool,
) -> bool {
    let current = snapshot(manager);
    if !force && last_snapshot.as_ref() == Some(&current) {
        return true;
    }
    if !write_json_line(output, &current) {
        return false;
    }
    *last_snapshot = Some(current);
    true
}

fn write_json_line(output: &mut impl Write, value: &Value) -> bool {
    serde_json::to_writer(&mut *output, value).is_ok()
        && output.write_all(b"\n").is_ok()
        && output.flush().is_ok()
}

fn read_input(sender: Sender<InputEvent>) {
    let stdin = io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut line = Vec::new();

    loop {
        line.clear();
        let bytes = match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(bytes) => bytes,
            Err(_) => {
                let _ = sender.send(InputEvent::Error("无法读取标准输入"));
                return;
            }
        };
        if bytes > MAX_INPUT_BYTES {
            if sender.send(InputEvent::Error("JSONL 行过长")).is_err() {
                return;
            }
            continue;
        }
        if line.last() == Some(&b'\n') {
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
        }
        let raw = match std::str::from_utf8(&line) {
            Ok(raw) => raw,
            Err(_) => {
                let _ = sender.send(InputEvent::Error("输入必须是 UTF-8 JSONL"));
                continue;
            }
        };
        if raw.is_empty() {
            let _ = sender.send(InputEvent::Error("JSONL 行不能为空"));
            continue;
        }
        let event = match parse_command(raw) {
            Ok(command) => InputEvent::Command(command),
            Err(message) => InputEvent::Error(message),
        };
        if sender.send(event).is_err() {
            return;
        }
    }

    let _ = sender.send(InputEvent::Closed);
}

fn parse_command(raw: &str) -> Result<Command, &'static str> {
    let value: Value = serde_json::from_str(raw).map_err(|_| "无效 JSONL")?;
    let object = value.as_object().ok_or("JSONL 必须是对象")?;
    let op = object
        .get("op")
        .and_then(Value::as_str)
        .ok_or("缺少字符串 op")?;

    match op {
        "send" => {
            if object.len() != 2 {
                return Err("send 只能包含 op 和 text");
            }
            let text = object
                .get("text")
                .and_then(Value::as_str)
                .ok_or("text 必须是字符串")?;
            if text.is_empty() {
                return Err("text 不能为空");
            }
            Ok(Command::Send(text.to_owned()))
        }
        "stop" => single_field_command(object, Command::Stop),
        "reconnect" => single_field_command(object, Command::Reconnect),
        "allow_once" => single_field_command(object, Command::AllowOnce),
        "cancel_wake" => single_field_command(object, Command::CancelWake),
        "snapshot" => single_field_command(object, Command::Snapshot),
        "quit" => single_field_command(object, Command::Quit),
        _ => Err("不支持的操作"),
    }
}

fn single_field_command(
    object: &Map<String, Value>,
    command: Command,
) -> Result<Command, &'static str> {
    if object.len() != 1 {
        return Err("该操作只接受 op 字段");
    }
    Ok(command)
}
