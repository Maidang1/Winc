//! `hc connect` 协议编码与解码（单行 JSON-RPC 2.0，基于 [`winc_config::Json`]）。
//!
//! 实测 `hc 0.1.23` 在普通模式下发送 `events.subscribe` 后，该连接只推送通知
//! （`event`、`heartbeat`、`missed`），不再回应后续请求；因此事件流与 RPC 请求使用各自独立的连接。

use std::path::PathBuf;

use winc_config::Json;

use crate::{
    ExecOutput, ExecParams, Foreground, Kind, Machine, MachineAddParams, MachineState, Status,
    Terminal,
};

/// 看板和终端操作所需的最小 `hc` RPC 方法集合。
pub const REQUIRED_METHODS: &[&str] = &[
    "events.subscribe",
    "terminal.run",
    "terminal.read",
    "terminal.kill",
    "terminal.interrupt",
];

/// `hello` 握手返回的能力摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloResult {
    /// `hc` 服务版本号。
    pub version: String,
    /// 服务端支持的方法列表。
    pub methods: Vec<String>,
}

impl HelloResult {
    /// 是否包含看板所需的全部方法。
    #[must_use]
    pub fn has_required_methods(&self) -> bool {
        REQUIRED_METHODS
            .iter()
            .all(|needed| self.methods.iter().any(|m| m == needed))
    }

    /// 服务端是否支持远端机器列表与管理（`machine.list`）。
    #[must_use]
    pub fn supports_machines(&self) -> bool {
        self.methods.iter().any(|m| m == "machine.list")
    }
}

/// JSON-RPC 错误对象。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcError {
    /// 错误码。
    pub code: i64,
    /// 可读的错误说明。
    pub message: String,
    /// `hc` 返回的稳定错误类别（`data.kind`）。
    pub kind: Option<String>,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(kind) = &self.kind {
            write!(f, "{kind}: {}", self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

/// 启动新 agent 终端的参数（`terminal.run`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunParams {
    /// 程序及参数；为空时使用目标机器的默认 shell。
    pub argv: Vec<String>,
    /// 工作目录；`None` 时由 `hc` 默认（远端为其主目录）。
    pub cwd: Option<PathBuf>,
    /// 远端机器名称（`--on`）；`None` 表示在本机运行。
    pub on: Option<String>,
    /// 初始终端尺寸 `(cols, rows)`。
    pub size: Option<(u16, u16)>,
    /// 可选名称（1–32 个小写字母、数字、`-`、`_`）。
    pub name: Option<String>,
}

/// `terminal.read` 的返回值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOutput {
    /// 屏幕或历史输出文本。
    pub text: String,
    /// 输出是否完整。
    pub complete: bool,
    /// 读取方式：`screen`、`history` 或 `stitched`。
    pub how: String,
}

/// 从 `hc connect` 收到的一条已解码消息。
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    /// 某次 RPC 请求的响应。
    Response {
        /// 对应的请求编号。
        id: u64,
        /// 成功返回 `result`，失败返回 [`RpcError`]。
        result: Result<Json, RpcError>,
    },
    /// 一条终端状态变更事件。
    Event {
        /// 服务端递增的事件序号。
        seq: Option<u64>,
        /// 解码后的事件内容。
        event: Box<Event>,
    },
    /// 服务端心跳（约每 15 秒一次）。
    Heartbeat {
        /// 服务端当前序号。
        seq: Option<u64>,
    },
    /// 订阅落后后服务端推送的完整快照。
    Missed {
        /// 快照对应的序号；之后不高于此值的事件应丢弃。
        seq: u64,
        /// 全部匹配终端的完整列表。
        terminals: Vec<Terminal>,
    },
    /// 忽略的通知（`labels`、`size`、`keep`、`doc` 或未来新增的类型）。
    Ignored,
}

/// 需要应用到 [`crate::Registry`] 的事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 新建终端。
    Created(Terminal),
    /// 终端重启。
    Restarted(Terminal),
    /// 终端进程结束。
    Finished {
        /// 终端地址。
        address: String,
        /// 退出码。
        exit_code: Option<i32>,
    },
    /// 终端记录已删除。
    Removed {
        /// 终端地址。
        address: String,
    },
    /// 终端的托管进程丢失（终端记录仍算存活，但前台进程已未知）。
    Lost {
        /// 终端地址。
        address: String,
    },
    /// 终端状态上报变更。
    Status {
        /// 终端地址。
        address: String,
        /// 新的状态记录。
        status: Option<Status>,
        /// 状态变更时间戳（毫秒）。
        status_ms: Option<u64>,
        /// 服务端报告的 `reported` 标志（旧版缺省时由调用方按 `status.is_some()` 补齐）。
        reported: Option<bool>,
    },
    /// 终端标题变更。
    Title {
        /// 终端地址。
        address: String,
        /// 新标题。
        title: String,
    },
    /// 终端轮次变更。
    Turn {
        /// 终端地址。
        address: String,
        /// 新轮次。
        turn: u64,
    },
    /// 终端前台进程变更。
    Foreground {
        /// 终端地址。
        address: String,
        /// 新的前台进程；结束或丢失时为 `None`。
        foreground: Option<Foreground>,
    },
    /// 订阅落后，附带完整快照。
    Missed {
        /// 快照对应的序号。
        seq: u64,
        /// 完整终端列表。
        terminals: Vec<Terminal>,
    },
}

fn request_line(id: u64, method: &str, params: Json) -> String {
    Json::object([
        ("jsonrpc", Json::String("2.0".to_owned())),
        ("id", Json::Number(id as f64)),
        ("method", Json::String(method.to_owned())),
        ("params", params),
    ])
    .compact()
}

/// 编码 `hello` 请求。
#[must_use]
pub fn encode_hello(id: u64) -> String {
    request_line(id, "hello", Json::object(std::iter::empty::<(&str, Json)>()))
}

/// 编码 `events.subscribe` 请求。
#[must_use]
pub fn encode_events_subscribe(id: u64) -> String {
    request_line(
        id,
        "events.subscribe",
        Json::object(std::iter::empty::<(&str, Json)>()),
    )
}

/// 编码 `terminal.run` 请求；固定设置 `no_parent: true`，避免从 `hc` 终端启动编辑器时误挂父级。
#[must_use]
pub fn encode_terminal_run(id: u64, params: &RunParams) -> String {
    let mut fields = vec![
        (
            "argv",
            Json::Array(params.argv.iter().cloned().map(Json::String).collect()),
        ),
        ("no_parent", Json::Bool(true)),
    ];
    if let Some(cwd) = params.cwd.as_ref().filter(|p| !p.as_os_str().is_empty()) {
        fields.push(("cwd", Json::String(cwd.to_string_lossy().into_owned())));
    }
    if let Some(on) = params.on.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("on", Json::String(on.to_owned())));
    }
    if let Some((cols, rows)) = params.size {
        fields.push((
            "size",
            Json::object([
                ("cols", Json::Number(f64::from(cols.max(1)))),
                ("rows", Json::Number(f64::from(rows.max(1)))),
            ]),
        ));
    }
    if let Some(name) = params.name.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("name", Json::String(name.to_owned())));
    }
    request_line(id, "terminal.run", Json::object(fields))
}

/// 编码 `machine.list` 请求。
#[must_use]
pub fn encode_machine_list(id: u64) -> String {
    request_line(
        id,
        "machine.list",
        Json::object(std::iter::empty::<(&str, Json)>()),
    )
}

/// 编码 `machine.add` 请求。
#[must_use]
pub fn encode_machine_add(id: u64, params: &MachineAddParams) -> String {
    let mut fields = Vec::new();
    if let Some(target) = params.target.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("target", Json::String(target.to_owned())));
    }
    if let Some(name) = params.name.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("name", Json::String(name.to_owned())));
    }
    if let Some(via) = params.via.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("via", Json::String(via.to_owned())));
    }
    if let Some(session) = params.session.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("session", Json::String(session.to_owned())));
    }
    if params.temporary {
        fields.push(("temporary", Json::Bool(true)));
    }
    request_line(id, "machine.add", Json::object(fields))
}

/// 编码 `machine.connect` 请求。
#[must_use]
pub fn encode_machine_connect(id: u64, machine: &str) -> String {
    request_line(
        id,
        "machine.connect",
        Json::object([("machine", Json::String(machine.to_owned()))]),
    )
}

/// 编码 `machine.rename` 请求。
#[must_use]
pub fn encode_machine_rename(id: u64, machine: &str, new_name: &str) -> String {
    request_line(
        id,
        "machine.rename",
        Json::object([
            ("machine", Json::String(machine.to_owned())),
            ("new_name", Json::String(new_name.to_owned())),
        ]),
    )
}

/// 编码 `machine.rm` 请求。
#[must_use]
pub fn encode_machine_rm(id: u64, machine: &str) -> String {
    request_line(
        id,
        "machine.rm",
        Json::object([("machine", Json::String(machine.to_owned()))]),
    )
}

/// 编码 `machine.exec` 请求（无终端执行命令并返回 base64 输出）。
#[must_use]
pub fn encode_machine_exec(id: u64, params: &ExecParams) -> String {
    let mut fields = Vec::new();
    if let Some(on) = params.on.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("on", Json::String(on.to_owned())));
    }
    if !params.argv.is_empty() {
        fields.push((
            "argv",
            Json::Array(params.argv.iter().cloned().map(Json::String).collect()),
        ));
    }
    if let Some(line) = params.line.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("line", Json::String(line.to_owned())));
    }
    if let Some(cwd) = params.cwd.as_deref().filter(|s| !s.is_empty()) {
        fields.push(("cwd", Json::String(cwd.to_owned())));
    }
    if let Some(timeout) = params.timeout {
        fields.push(("timeout", Json::Number(timeout as f64)));
    }
    request_line(id, "machine.exec", Json::object(fields))
}

/// 编码 `terminal.read` 请求。
#[must_use]
pub fn encode_terminal_read(id: u64, terminal: &str, lines: Option<usize>) -> String {
    let mut fields = vec![("terminal", Json::String(terminal.to_owned()))];
    if let Some(lines) = lines {
        fields.push(("lines", Json::Number(lines as f64)));
    }
    request_line(id, "terminal.read", Json::object(fields))
}

/// 编码 `terminal.send` 请求：粘贴 `text` 并按回车。
///
/// 不设 `force`：程序正在等用户确认时由 `hc` 拒绝，文字不会被当成对确认框的回答。
#[must_use]
pub fn encode_terminal_send(id: u64, terminal: &str, text: &str) -> String {
    request_line(
        id,
        "terminal.send",
        Json::object([
            ("terminal", Json::String(terminal.to_owned())),
            ("text", Json::String(text.to_owned())),
        ]),
    )
}

/// 编码 `terminal.keys` 请求：向终端发送命名按键（如 `shift+tab`、`esc`、`enter`）。
#[must_use]
pub fn encode_terminal_keys(id: u64, terminal: &str, keys: &[String]) -> String {
    request_line(
        id,
        "terminal.keys",
        Json::object([
            ("terminal", Json::String(terminal.to_owned())),
            (
                "keys",
                Json::Array(keys.iter().cloned().map(Json::String).collect()),
            ),
        ]),
    )
}

/// 编码 `terminal.kill` 请求。
#[must_use]
pub fn encode_terminal_kill(id: u64, terminal: &str) -> String {
    request_line(
        id,
        "terminal.kill",
        Json::object([("terminal", Json::String(terminal.to_owned()))]),
    )
}

/// 编码 `terminal.interrupt` 请求。
#[must_use]
pub fn encode_terminal_interrupt(id: u64, terminal: &str) -> String {
    request_line(
        id,
        "terminal.interrupt",
        Json::object([("terminal", Json::String(terminal.to_owned()))]),
    )
}

/// 解码从 `hc connect` 读到的一行 JSON-RPC 文本。
///
/// 空行或非 JSON 文本返回 `None`；不认识的通知类型返回 `Some(Message::Ignored)`。
#[must_use]
pub fn decode_line(line: &str) -> Option<Message> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let root = Json::parse(trimmed)?;
    let obj = root.as_object()?;

    if let Some(id) = obj.get("id").and_then(as_u64) {
        if let Some(err) = obj.get("error") {
            return Some(Message::Response {
                id,
                result: Err(decode_error(err)),
            });
        }
        let result = obj.get("result").cloned().unwrap_or(Json::Null);
        return Some(Message::Response {
            id,
            result: Ok(result),
        });
    }

    let method = obj.get("method").and_then(Json::as_str)?;
    let params = obj.get("params");
    match method {
        "heartbeat" => Some(Message::Heartbeat {
            seq: params.and_then(|p| p.get("seq")).and_then(as_u64),
        }),
        "missed" => {
            let params = params?;
            let seq = params.get("seq").and_then(as_u64).unwrap_or(0);
            let terminals = decode_terminal_list(params.get("terminals"));
            Some(Message::Missed { seq, terminals })
        }
        "event" => decode_event_params(params?),
        _ => Some(Message::Ignored),
    }
}

fn decode_error(value: &Json) -> RpcError {
    RpcError {
        code: value.get("code").and_then(as_i64).unwrap_or(-1),
        message: value
            .get("message")
            .and_then(Json::as_str)
            .unwrap_or("unknown error")
            .to_owned(),
        kind: value
            .get("data")
            .and_then(|d| d.get("kind"))
            .and_then(Json::as_str)
            .map(str::to_owned),
    }
}

fn decode_event_params(params: &Json) -> Option<Message> {
    let kind = params.get("type").and_then(Json::as_str)?;
    let seq = params.get("seq").and_then(as_u64);
    let data = params.get("data");
    let address = params
        .get("terminal")
        .and_then(Json::as_str)
        .map(str::to_owned);

    let event = match kind {
        "created" => Event::Created(decode_terminal(data?)?),
        "restarted" => Event::Restarted(decode_terminal(data?)?),
        "finished" => Event::Finished {
            address: address?,
            exit_code: data
                .and_then(|d| d.get("exit_code"))
                .and_then(as_i64)
                .and_then(|n| i32::try_from(n).ok()),
        },
        "removed" => Event::Removed { address: address? },
        "lost" => Event::Lost { address: address? },
        "status" => {
            let data = data?;
            let status = data.get("status").and_then(decode_status_opt);
            let status_ms = data.get("status_ms").and_then(as_u64);
            let reported = data.get("reported").and_then(Json::as_bool);
            Event::Status {
                address: address?,
                status,
                status_ms,
                reported,
            }
        }
        "title" => Event::Title {
            address: address?,
            title: data
                .and_then(|d| d.get("title"))
                .and_then(Json::as_str)
                .unwrap_or_default()
                .to_owned(),
        },
        "turn" => Event::Turn {
            address: address?,
            turn: data.and_then(|d| d.get("turn")).and_then(as_u64)?,
        },
        "foreground" => {
            let foreground = data.and_then(decode_foreground_opt);
            Event::Foreground {
                address: address?,
                foreground,
            }
        }
        "missed" => {
            let data = data?;
            let snap_seq = data
                .get("seq")
                .and_then(as_u64)
                .or(seq)
                .unwrap_or(0);
            let terminals = decode_terminal_list(data.get("terminals"));
            return Some(Message::Missed {
                seq: snap_seq,
                terminals,
            });
        }
        // `labels`、`size`、`keep`、`doc` 及其他不认识的事件一律忽略。
        _ => return Some(Message::Ignored),
    };

    Some(Message::Event {
        seq,
        event: Box::new(event),
    })
}

/// 解码 `hello` 的 `result`。
#[must_use]
pub fn decode_hello(value: &Json) -> Option<HelloResult> {
    let obj = value.as_object()?;
    let version = obj
        .get("version")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let methods = obj
        .get("methods")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Some(HelloResult { version, methods })
}

/// 解码 `events.subscribe` 的 `result`，返回 `(seq, terminals)`。
#[must_use]
pub fn decode_subscribe(value: &Json) -> Option<(u64, Vec<Terminal>)> {
    let obj = value.as_object()?;
    let seq = obj.get("seq").and_then(as_u64).unwrap_or(0);
    let terminals = decode_terminal_list(obj.get("terminals"));
    Some((seq, terminals))
}

/// 解码 `terminal.run` 的 `result`。
#[must_use]
pub fn decode_run_result(value: &Json) -> Option<Terminal> {
    decode_terminal(value)
}

/// 解码 `terminal.read` 的 `result`。
#[must_use]
pub fn decode_read_result(value: &Json) -> Option<ReadOutput> {
    let obj = value.as_object()?;
    Some(ReadOutput {
        text: obj.get("text").and_then(Json::as_str)?.to_owned(),
        complete: obj.get("complete").and_then(Json::as_bool).unwrap_or(true),
        how: obj
            .get("how")
            .and_then(Json::as_str)
            .unwrap_or("screen")
            .to_owned(),
    })
}

/// 解码单个远端机器记录（兼容 `MachineView` 与不含 `state` 的 `Machine`）。
#[must_use]
pub fn decode_machine(value: &Json) -> Option<Machine> {
    let obj = value.as_object()?;
    let name = obj.get("name").and_then(Json::as_str)?.to_owned();
    let target = obj
        .get("target")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let host = obj
        .get("host")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let id = obj
        .get("id")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let state = obj
        .get("state")
        .and_then(Json::as_str)
        .map_or(MachineState::Connected, MachineState::parse);
    let version = obj
        .get("version")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let via = obj.get("via").and_then(Json::as_bool).unwrap_or(false);
    let temporary = obj
        .get("temporary")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    let session = obj
        .get("session")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let why = obj
        .get("why")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let since_ms = obj.get("since_ms").and_then(as_u64);
    Some(Machine {
        name,
        target,
        host,
        id,
        state,
        version,
        via,
        temporary,
        session,
        why,
        since_ms,
    })
}

/// 解码 `machine.list` 的 `result`。
#[must_use]
pub fn decode_machine_list(value: &Json) -> Option<Vec<Machine>> {
    let items = value.as_object()?.get("machines")?.as_array()?;
    Some(items.iter().filter_map(decode_machine).collect())
}

/// 标准 RFC 4648 base64 解码（忽略 ASCII 空白）。
#[must_use]
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let table = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    if !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let a = table(chunk[0])?;
        let b = table(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = table(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = table(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

/// 解码 `machine.exec` 的 `result`。
#[must_use]
pub fn decode_exec_result(value: &Json) -> Option<ExecOutput> {
    let obj = value.as_object()?;
    let code = obj
        .get("code")
        .and_then(as_i64)
        .and_then(|n| i32::try_from(n).ok());
    let stdout = obj
        .get("stdout")
        .and_then(Json::as_str)
        .map_or_else(|| Some(Vec::new()), decode_base64)?;
    let stderr = obj
        .get("stderr")
        .and_then(Json::as_str)
        .map_or_else(|| Some(Vec::new()), decode_base64)?;
    let timed_out = obj
        .get("timed_out")
        .and_then(Json::as_bool)
        .unwrap_or(false);
    Some(ExecOutput {
        code,
        stdout,
        stderr,
        timed_out,
    })
}

fn decode_terminal_list(value: Option<&Json>) -> Vec<Terminal> {
    value
        .and_then(Json::as_array)
        .map(|items| items.iter().filter_map(decode_terminal).collect())
        .unwrap_or_default()
}

/// 解码单个终端记录；忽略不认识的字段。
#[must_use]
pub fn decode_terminal(value: &Json) -> Option<Terminal> {
    let obj = value.as_object()?;
    let address = obj.get("address").and_then(Json::as_str)?.to_owned();
    let parent = obj
        .get("parent")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let name = obj
        .get("name")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let argv = obj
        .get("argv")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Json::as_str)
        .map_or_else(PathBuf::new, PathBuf::from);
    let foreground = obj.get("foreground").and_then(decode_foreground_opt);
    let title = obj
        .get("title")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .to_owned();
    let status = obj.get("status").and_then(decode_status_opt);
    let reported = obj
        .get("reported")
        .and_then(Json::as_bool)
        .unwrap_or(status.is_some());
    let status_ms = obj.get("status_ms").and_then(as_u64);
    let created_ms = obj.get("created_ms").and_then(as_u64).unwrap_or(0);
    let live = obj
        .get("state")
        .and_then(Json::as_str)
        .is_some_and(|s| s == "live");
    let exit_code = obj
        .get("exit_code")
        .and_then(as_i64)
        .and_then(|n| i32::try_from(n).ok());
    let turn = obj.get("turn").and_then(as_u64).unwrap_or(0);

    Some(Terminal {
        address,
        parent,
        name,
        argv,
        cwd,
        foreground,
        title,
        reported,
        status,
        status_ms,
        created_ms,
        live,
        exit_code,
        turn,
    })
}

fn decode_foreground_opt(value: &Json) -> Option<Foreground> {
    let obj = value.as_object()?;
    let name = obj.get("name").and_then(Json::as_str)?.to_owned();
    let argv = obj
        .get("argv")
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let cwd = obj
        .get("cwd")
        .and_then(Json::as_str)
        .map_or_else(PathBuf::new, PathBuf::from);
    let pid = (obj.get("pid").and_then(as_u64)).and_then(|pid| u32::try_from(pid).ok());
    Some(Foreground {
        name,
        argv,
        cwd,
        pid,
    })
}

fn decode_status_opt(value: &Json) -> Option<Status> {
    let obj = value.as_object()?;
    let state = obj.get("state").and_then(Json::as_str)?.to_owned();
    let app = obj
        .get("app")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let kind = obj
        .get("kind")
        .and_then(Json::as_str)
        .and_then(Kind::parse);
    let title = obj
        .get("title")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let msg = obj
        .get("msg")
        .and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    Some(Status {
        app,
        state,
        kind,
        title,
        msg,
    })
}

fn as_u64(value: &Json) -> Option<u64> {
    let n = value.as_number()?;
    if !n.is_finite() || n < 0.0 {
        return None;
    }
    Some(n as u64)
}

fn as_i64(value: &Json) -> Option<i64> {
    let n = value.as_number()?;
    if !n.is_finite() {
        return None;
    }
    Some(n as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;

    #[test]
    fn encodes_requests_as_single_line_json() {
        let hello = encode_hello(1);
        assert!(!hello.contains('\n'));
        assert!(hello.contains("\"method\":\"hello\""));
        assert!(hello.contains("\"id\":1"));

        let run = encode_terminal_run(
            7,
            &RunParams {
                argv: vec!["claude".into(), "fix bug".into()],
                cwd: Some(PathBuf::from("/tmp/repo")),
                on: None,
                size: Some((120, 40)),
                name: Some("worker".into()),
            },
        );
        let parsed = Json::parse(&run).unwrap();
        assert_eq!(parsed.get("method").and_then(Json::as_str), Some("terminal.run"));
        let params = parsed.get("params").unwrap();
        assert_eq!(params.get("no_parent").and_then(Json::as_bool), Some(true));
        assert_eq!(params.get("name").and_then(Json::as_str), Some("worker"));
        assert!(params.get("on").is_none());
        assert_eq!(
            params.get("size").and_then(|s| s.get("cols")).and_then(as_u64),
            Some(120)
        );
        assert_eq!(
            params.get("size").and_then(|s| s.get("rows")).and_then(as_u64),
            Some(40)
        );

        let remote_run = encode_terminal_run(
            8,
            &RunParams {
                argv: Vec::new(),
                cwd: None,
                on: Some("10.36.30.35".into()),
                size: Some((100, 30)),
                name: None,
            },
        );
        let rparsed = Json::parse(&remote_run).unwrap();
        let rparams = rparsed.get("params").unwrap();
        assert_eq!(rparams.get("on").and_then(Json::as_str), Some("10.36.30.35"));
        assert!(rparams.get("cwd").is_none());
        assert_eq!(rparams.get("no_parent").and_then(Json::as_bool), Some(true));
        assert_eq!(rparams.get("argv").and_then(Json::as_array).map(<[_]>::len), Some(0));
    }

    #[test]
    fn encodes_and_decodes_machine_rpcs() {
        let list = Json::parse(&encode_machine_list(1)).unwrap();
        assert_eq!(list.get("method").and_then(Json::as_str), Some("machine.list"));

        let add = Json::parse(&encode_machine_add(
            2,
            &MachineAddParams {
                target: Some("liuwei.felix@10.36.30.35".into()),
                name: Some("devbox".into()),
                via: None,
                session: Some("work".into()),
                temporary: true,
            },
        ))
        .unwrap();
        assert_eq!(add.get("method").and_then(Json::as_str), Some("machine.add"));
        let ap = add.get("params").unwrap();
        assert_eq!(ap.get("target").and_then(Json::as_str), Some("liuwei.felix@10.36.30.35"));
        assert_eq!(ap.get("name").and_then(Json::as_str), Some("devbox"));
        assert_eq!(ap.get("session").and_then(Json::as_str), Some("work"));
        assert_eq!(ap.get("temporary").and_then(Json::as_bool), Some(true));
        assert!(ap.get("via").is_none());

        let conn = Json::parse(&encode_machine_connect(3, "cage")).unwrap();
        assert_eq!(conn.get("method").and_then(Json::as_str), Some("machine.connect"));
        assert_eq!(conn.get("params").and_then(|p| p.get("machine")).and_then(Json::as_str), Some("cage"));

        let ren = Json::parse(&encode_machine_rename(4, "old", "new")).unwrap();
        assert_eq!(ren.get("method").and_then(Json::as_str), Some("machine.rename"));
        assert_eq!(ren.get("params").and_then(|p| p.get("new_name")).and_then(Json::as_str), Some("new"));

        let rm = Json::parse(&encode_machine_rm(5, "cage")).unwrap();
        assert_eq!(rm.get("method").and_then(Json::as_str), Some("machine.rm"));

        // 真实 hc 0.1.23 machine.list 响应（含 via=true 与 via=false）。
        let sample = r#"{"machines":[{"host":"lima-claude-cage-workspace-2c85e","id":"7b5beedf2a16f0e7fb5e0251794cebb2","keeps_running_after_logout":true,"logout_linger_user":"cage","name":"cage","session":null,"state":"connected","target":"ssh -a -T -F /tmp/ssh.config lima-box","temporary":false,"version":"0.1.23","via":true},{"host":"n36-030-035","id":"17b5d914f1e5bc7ac5723c378f9820bf","keeps_running_after_logout":false,"logout_linger_user":"liuwei.felix","name":"10.36.30.35","session":null,"state":"needs_login","target":"liuwei.felix@10.36.30.35","temporary":false,"version":"0.1.23","via":false,"why":"password required","since_ms":12345}]}"#;
        let machines = decode_machine_list(&Json::parse(sample).unwrap()).unwrap();
        assert_eq!(machines.len(), 2);
        assert_eq!(machines[0].name, "cage");
        assert!(machines[0].via);
        assert_eq!(machines[0].state, MachineState::Connected);
        assert_eq!(machines[1].name, "10.36.30.35");
        assert!(!machines[1].via);
        assert_eq!(machines[1].state, MachineState::NeedsLogin);
        assert_eq!(machines[1].why.as_deref(), Some("password required"));
        assert_eq!(machines[1].since_ms, Some(12345));

        // machine.add / machine.rename 返回不含 state 时默认 Connected。
        let added = decode_machine(
            &Json::parse(r#"{"name":"vps","target":"can@vps","id":"abc","host":"vps-host","version":"0.1.23"}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(added.state, MachineState::Connected);
        assert_eq!(added.host, "vps-host");
    }

    #[test]
    fn encodes_and_decodes_machine_exec_and_base64() {
        let req = Json::parse(&encode_machine_exec(
            9,
            &ExecParams {
                on: Some("10.36.30.35".into()),
                argv: Vec::new(),
                line: Some("pwd".into()),
                cwd: None,
                timeout: Some(10),
            },
        ))
        .unwrap();
        assert_eq!(req.get("method").and_then(Json::as_str), Some("machine.exec"));
        let p = req.get("params").unwrap();
        assert_eq!(p.get("on").and_then(Json::as_str), Some("10.36.30.35"));
        assert_eq!(p.get("line").and_then(Json::as_str), Some("pwd"));
        assert_eq!(p.get("timeout").and_then(as_u64), Some(10));
        assert!(p.get("argv").is_none());

        assert_eq!(decode_base64("").as_deref(), Some(&b""[..]));
        assert_eq!(decode_base64("YWJj").as_deref(), Some(&b"abc"[..]));
        assert_eq!(decode_base64("YQ==").as_deref(), Some(&b"a"[..]));
        assert!(decode_base64("!!!").is_none());

        let resp = Json::parse(
            r#"{"code":0,"ms":61,"signal":null,"stderr":"","stdout":"L2hvbWUvbGl1d2VpLmZlbGl4Cg==","timed_out":false,"truncated":false}"#,
        )
        .unwrap();
        let out = decode_exec_result(&resp).unwrap();
        assert_eq!(out.code, Some(0));
        assert_eq!(out.stdout, b"/home/liuwei.felix\n");
        assert!(out.stderr.is_empty());
        assert!(!out.timed_out);
    }

    #[test]
    fn tolerates_unknown_fields_events_and_states() {
        let unknown_evt =
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":9,"terminal":"t1","type":"labels","data":{"k":"v"}}}"#;
        assert_eq!(decode_line(unknown_evt), Some(Message::Ignored));

        let future_evt =
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":10,"terminal":"t1","type":"future_kind","data":{"x":1}}}"#;
        assert_eq!(decode_line(future_evt), Some(Message::Ignored));

        let keep_evt =
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":11,"terminal":"t1","type":"keep","data":{"keep":true}}}"#;
        assert_eq!(decode_line(keep_evt), Some(Message::Ignored));

        let size_evt =
            r#"{"jsonrpc":"2.0","method":"event","params":{"seq":12,"terminal":"t1","type":"size","data":{"cols":80,"rows":24}}}"#;
        assert_eq!(decode_line(size_evt), Some(Message::Ignored));

        let term_json = r#"{"address":"t9","argv":["claude"],"cwd":"/repo","state":"live","created_ms":100,"reported":true,"status":{"app":"claude","state":"thinking_hard","extra_field":123},"future_field":"ok"}"#;
        let term = decode_terminal(&Json::parse(term_json).unwrap()).unwrap();
        assert_eq!(term.state(), State::Unknown);
        assert!(term.live);
        assert!(term.reported);
    }

    #[test]
    fn decodes_heartbeat_and_hello() {
        let hb = r#"{"jsonrpc":"2.0","method":"heartbeat","params":{"seq":542910}}"#;
        assert_eq!(decode_line(hb), Some(Message::Heartbeat { seq: Some(542910) }));

        let hello = r#"{"id":1,"jsonrpc":"2.0","result":{"version":"0.1.23","methods":["hello","events.subscribe","terminal.run","terminal.read","terminal.kill","terminal.interrupt"]}}"#;
        let Some(Message::Response { id: 1, result: Ok(val) }) = decode_line(hello) else {
            panic!("expected hello response");
        };
        let parsed = decode_hello(&val).unwrap();
        assert_eq!(parsed.version, "0.1.23");
        assert!(parsed.has_required_methods());

        let missing = HelloResult {
            version: "0.0.1".into(),
            methods: vec!["events.subscribe".into()],
        };
        assert!(!missing.has_required_methods());
    }

    #[test]
    fn encodes_terminal_keys_request() {
        let keys = vec!["shift+tab".to_owned(), "enter".to_owned()];
        let line = encode_terminal_keys(7, "t9", &keys);
        let json = Json::parse(line.trim()).unwrap();
        assert_eq!(json.get("id").and_then(as_u64), Some(7));
        assert_eq!(
            json.get("method").and_then(Json::as_str),
            Some("terminal.keys")
        );
        let params = json.get("params").unwrap();
        assert_eq!(params.get("terminal").and_then(Json::as_str), Some("t9"));
        let arr = params.get("keys").and_then(Json::as_array).unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].as_str(), Some("shift+tab"));
        assert_eq!(arr[1].as_str(), Some("enter"));
    }
}
