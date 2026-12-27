//! 从 agent 自己写的会话文件读取对话，供聊天视图显示。
//!
//! 支持的 agent 见 [`ChatAgent`]。会话的查找在 [`Places::locate`]，内容由 [`Transcript`] 读取：
//! 多数 agent 逐行追加 JSON，OpenCode 和 Antigravity 的一部分内容在 SQLite 数据库里。
//!
//! Claude Code 在 `<配置目录>/sessions/<pid>.json` 记下每个进程现在的会话编号（`/clear`、`/resume`
//! 之后随之改变），对话本身逐行追加在 `<配置目录>/projects/<目录>/<会话编号>.jsonl`。只按前台进程的
//! pid 对应会话，不按目录猜：同一目录可能有几个 Claude，显示别人的对话比不显示更糟。
//!
//! 这些文件都是各 agent 的内部格式：不认识的行和字段一律跳过。

pub mod catalog;
mod database;
mod detail;
mod formats;
mod locate;
mod process;
mod tasks;
pub use detail::{FileChange, ToolDetail};
pub use tasks::{BackgroundTask, BackgroundTaskState, Task, TaskStatus};

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use winc_config::Json;

pub use locate::{Found, Front, Places, Session};

/// 能显示成对话的 agent。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChatAgent {
    /// Claude Code。
    Claude,
    /// Codex。
    Codex,
    /// Antigravity（`agy`）。
    Antigravity,
    /// pi。
    Pi,
    /// oh-my-pi，会话格式与 pi 相同。
    Omp,
    /// `OpenCode`。
    OpenCode,
    /// Grok Build。
    Grok,
}

impl ChatAgent {
    /// 全部支持的 agent。
    pub const ALL: [Self; 7] = [
        Self::Claude,
        Self::Codex,
        Self::Antigravity,
        Self::Pi,
        Self::Omp,
        Self::OpenCode,
        Self::Grok,
    ];

    /// 界面上显示的名称。
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Pi => "pi",
            Self::Omp => "omp",
            Self::OpenCode => "OpenCode",
            Self::Grok => "Grok",
        }
    }

    /// 它的程序名，小写。
    #[must_use]
    pub fn programs(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude", "claude-code"],
            Self::Codex => &["codex"],
            Self::Antigravity => &["antigravity", "agy", "antigravity-cli"],
            Self::Pi => &["pi"],
            Self::Omp => &["omp"],
            Self::OpenCode => &["opencode"],
            Self::Grok => &["grok"],
        }
    }

    /// 程序名 `name`（小写，不带路径）对应的 agent。
    #[must_use]
    pub fn from_program(name: &str) -> Option<Self> {
        (Self::ALL.into_iter()).find(|agent| agent.programs().contains(&name))
    }
}

/// 首次打开时最多从文件末尾读取的字节数：很长的会话只显示最近的部分。
const TAIL_BYTES: u64 = 4 << 20;

/// 工具调用的进展。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolState {
    /// 还没有结果。
    Running,
    /// 已完成。
    Done,
    /// 失败或被拒绝。
    Failed,
}

/// 会话中读出的模型、思考强度、授权模式和上下文用量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TranscriptMeta {
    /// 当前模型标识（原始字符串，界面用 [`format_model_name`] 缩短）。
    pub model: Option<String>,
    /// 思考/推理强度（如 `low`、`medium`、`high`、`xhigh`、`max`、`off`）。
    pub effort: Option<String>,
    /// 授权模式（如 `default`、`acceptEdits`、`plan`、`auto`、`bypassPermissions`、`never`）。
    pub permission: Option<String>,
    /// 最近一轮的上下文 token 数。
    pub context_tokens: Option<u64>,
    /// 已知的上下文窗口上限（token）。
    pub context_window: Option<u64>,
}

/// 把原始模型标识整理成适合放在工具栏上的短名称。
#[must_use]
pub fn format_model_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let mut name = name.to_owned();
    for suffix in ["-xhigh", "-high", "-medium", "-low", "-thinking"] {
        if let Some(stem) = name.strip_suffix(suffix)
            && !stem.is_empty()
        {
            name = stem.to_owned();
            break;
        }
    }
    // 去掉末尾 `-YYYYMMDD` 日期。
    if name.len() > 9 {
        let split = name.len() - 9;
        if name.as_bytes()[split] == b'-' && name[split + 1..].bytes().all(|b| b.is_ascii_digit()) {
            name.truncate(split);
        }
    }
    let lower = name.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("claude-") {
        let parts: Vec<&str> = rest.split('-').collect();
        if let Some((family, version)) = parts.split_first()
            && matches!(*family, "opus" | "sonnet" | "haiku")
        {
            let mut chars = family.chars();
            let title = chars.next().map_or_else(String::new, |c| {
                c.to_uppercase().to_string() + chars.as_str()
            });
            if version.is_empty() {
                return title;
            }
            return format!("{title} {}", version.join("."));
        }
    }
    if let Some(rest) = lower.strip_prefix("gemini-") {
        let parts: Vec<String> = rest
            .split('-')
            .map(|p| {
                let mut chars = p.chars();
                chars.next().map_or_else(String::new, |c| {
                    c.to_uppercase().to_string() + chars.as_str()
                })
            })
            .collect();
        return format!("Gemini {}", parts.join(" "));
    }
    if let Some(rest) = lower.strip_prefix("gpt-") {
        return format!("GPT-{rest}");
    }
    if let Some(rest) = lower.strip_prefix("deepseek-") {
        let parts: Vec<String> = rest
            .split('-')
            .map(|p| {
                if p.starts_with('v') && p[1..].bytes().any(|b| b.is_ascii_digit()) {
                    p.to_owned()
                } else {
                    let mut chars = p.chars();
                    chars.next().map_or_else(String::new, |c| {
                        c.to_uppercase().to_string() + chars.as_str()
                    })
                }
            })
            .collect();
        return format!("DeepSeek {}", parts.join(" "));
    }
    name
}

/// 把 token 数格式化成短文字（如 `850`、`1.5k`、`320k`、`1.2M`）。
#[must_use]
pub fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 10_000 {
        let text = format!("{:.1}", tokens as f64 / 1_000.0);
        return format!("{}k", text.trim_end_matches(".0"));
    }
    if tokens < 1_000_000 {
        return format!("{}k", (tokens + 500) / 1_000);
    }
    let text = format!("{:.1}", tokens as f64 / 1_000_000.0);
    format!("{}M", text.trim_end_matches(".0"))
}

/// 对话中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatItem {
    /// 用户发出的消息或斜杠命令。
    User(String),
    /// agent 的回复（Markdown）。
    Assistant(String),
    /// agent 的思考过程（折叠显示）。
    Thinking(String),
    /// 一次工具调用。
    Tool {
        /// 工具名，例如 `Bash`。
        name: String,
        /// 参数摘要：命令、路径等，只有一行。
        detail: String,
        /// 进展。
        state: ToolState,
    },
    /// 用户中断了 agent。
    Interrupted,
    /// 上下文在此处压缩过。
    Compacted,
    /// agent 报告的错误，例如请求失败。
    Error(String),
}

/// 返回 Claude Code 可能使用的配置目录：`CLAUDE_CONFIG_DIR` 和 `~/.claude`。
#[must_use]
pub fn claude_config_dirs() -> Vec<PathBuf> {
    let custom = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from);
    let home = std::env::home_dir().map(|home| home.join(".claude"));
    let mut dirs: Vec<PathBuf> = custom.into_iter().chain(home).collect();
    dirs.dedup();
    dirs
}

/// 会话编号用来拼文件名，只接受字母、数字、`-` 和 `_`。
fn valid_session(id: &str) -> bool {
    id.len() >= 8 && (id.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// 返回进程 `pid` 现在的 Claude 会话编号。
#[must_use]
pub fn claude_session(config_dirs: &[PathBuf], pid: u32) -> Option<String> {
    config_dirs.iter().find_map(|dir| {
        let text =
            std::fs::read_to_string(dir.join("sessions").join(format!("{pid}.json"))).ok()?;
        let json = Json::parse(&text).or_else(|| Json::parse(first_object(&text)?))?;
        let id = json.get("sessionId")?.as_str()?;
        valid_session(id).then(|| id.to_owned())
    })
}

/// 返回 `text` 中第一个完整的 JSON 对象。
///
/// Claude Code 原地重写会话文件，较短的内容可能盖不住较长的旧内容，末尾留下几个多余的字节。
fn first_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let (mut depth, mut quoted, mut escaped) = (0usize, false, false);
    for (i, b) in text.bytes().enumerate().skip(start) {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// 查找会话 `id` 的对话文件：先看工作目录 `cwd` 对应的文件夹，再看其余文件夹。
#[must_use]
pub fn claude_transcript(config_dirs: &[PathBuf], id: &str, cwd: &Path) -> Option<PathBuf> {
    if !valid_session(id) {
        return None;
    }
    let file = format!("{id}.jsonl");
    let folder: String = (cwd.to_string_lossy().chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let direct = (config_dirs.iter())
        .map(|dir| dir.join("projects").join(&folder).join(&file))
        .find(|path| path.is_file());
    direct.or_else(|| {
        (config_dirs.iter())
            .filter_map(|dir| std::fs::read_dir(dir.join("projects")).ok())
            .flatten()
            .filter_map(Result::ok)
            .map(|entry| entry.path().join(&file))
            .find(|path| path.is_file())
    })
}

/// 与 [`Transcript::items`] 下标一一对应的条目元数据，供代码快照对齐与会话回退定位。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemMeta {
    /// 源会话中的消息编号（如 Claude `uuid`、pi `id`、Antigravity `agy-<step>`）。
    pub id: Option<String>,
    /// 该条目的 Unix 毫秒时间戳。
    pub timestamp_ms: Option<i64>,
    /// 该行在原 JSONL 文件中的起始字节偏移。
    pub byte_offset: Option<u64>,
    /// 该行在原 JSONL 文件中的结束字节偏移（不含末尾换行）。
    pub byte_end: Option<u64>,
    /// 该条用户消息之前最近一次助手/工具活动时间戳（毫秒）。
    pub activity_before_ms: Option<i64>,
    /// 该条用户消息之后最近一次助手/工具活动时间戳（毫秒）。
    pub activity_after_ms: Option<i64>,
    /// Antigravity 对应的 `step_index`。
    pub step_index: Option<i64>,
    /// 工具调用的完整命令、输出和改动；没有明细时为 `None`。
    pub tool: Option<Arc<ToolDetail>>,
}

/// 解析 RFC3339 时间戳字符串（支持 `Z`、`+HH:MM`、`-HH:MM` 和小数秒）为 Unix 毫秒。
#[must_use]
pub fn parse_rfc3339_ms(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
    {
        return None;
    }
    let num = |a: usize, b: usize| -> Option<i64> { s.get(a..b)?.parse().ok() };
    let year = num(0, 4)?;
    let month = num(5, 7)?;
    let day = num(8, 10)?;
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let hour = num(11, 13)?;
    let minute = num(14, 16)?;
    let second = num(17, 19)?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut pos = 19;
    let mut millis = 0_i64;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let frac_start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        let frac = &s[frac_start..pos];
        if frac.is_empty() {
            return None;
        }
        let mut scale = 100_i64;
        for d in frac.bytes().take(3) {
            millis += i64::from(d - b'0') * scale;
            scale /= 10;
        }
    }
    let offset_secs = match bytes.get(pos) {
        None | Some(b'Z' | b'z') => 0_i64,
        Some(sign @ (b'+' | b'-')) => {
            let sign = if *sign == b'+' { 1_i64 } else { -1_i64 };
            let off_h = num(pos + 1, pos + 3)?;
            let min_start = if bytes.get(pos + 3) == Some(&b':') {
                pos + 4
            } else {
                pos + 3
            };
            let off_m = num(min_start, min_start + 2)?;
            sign * (off_h * 3600 + off_m * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second - offset_secs;
    Some(secs * 1_000 + millis)
}

/// Howard Hinnant 算法：公历 `(year, month, day)` 转为距 `1970-01-01` 的天数。
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// 解析单行 JSONL 时暂存的定位元数据。
#[derive(Debug, Clone, Default)]
struct LineCtx {
    id: Option<String>,
    timestamp_ms: Option<i64>,
    byte_offset: Option<u64>,
    byte_end: Option<u64>,
    step_index: Option<i64>,
}

/// 一份正在读取的对话。
///
/// [`Transcript::poll`] 每次只读新增的完整行；各项用 [`Arc`] 保存，没有变化的项指针不变，
/// 界面据此沿用排好的版。
#[derive(Debug)]
pub struct Transcript {
    session: Session,
    /// 内容在数据库里时的连接。
    database: Option<database::Database>,
    /// 下次从这里读起，总在一行的开头。
    offset: u64,
    /// 上次完整行的末尾。文件被整体重写时长度也可能变大，此时不能沿用旧偏移。
    boundary: Vec<u8>,
    /// 开头还有没读取的部分。
    truncated: bool,
    items: Vec<Arc<ChatItem>>,
    /// 与 `items` 严格等长的定位与时间戳元数据。
    metas: Vec<ItemMeta>,
    /// 当前正在解析的 JSONL 行上下文。
    current_line: LineCtx,
    /// 最近一次助手/工具活动时间戳（毫秒）。
    last_activity_ms: Option<i64>,
    codex_context_end: Option<u64>,
    tail_start: u64,
    /// 最近读出的会话元数据。
    meta: TranscriptMeta,
    tasks: tasks::Tasks,
    /// 当前会话跟踪的后台任务（所有运行中的 + 最近 16 条已结束的）。
    background_tasks: Vec<BackgroundTask>,
    /// Claude Code 中声明了 `run_in_background: true` 的工具调用编号。
    claude_bg_calls: HashSet<String>,
    /// 还没有结果的工具调用：编号 → 在 `items` 中的下标。
    running: HashMap<String, usize>,
    /// Codex 待配对的工具调用元数据（如 `write_stdin`、`wait`、`spawn_agent`）。
    codex_calls: HashMap<String, formats::CodexCall>,
    /// Antigravity 的调用没有编号，结果按先后对应最近一次回复里的调用。
    waiting: VecDeque<usize>,
    /// Antigravity 各步的编号和它之前的项数；编号变小说明回退过。
    steps: Vec<(i64, usize)>,
}

impl Transcript {
    /// 打开会话 `session`，先不读取内容。
    #[must_use]
    pub fn new(session: Session) -> Self {
        Self {
            database: database::Database::of(&session),
            session,
            offset: 0,
            boundary: Vec::new(),
            truncated: false,
            items: Vec::new(),
            metas: Vec::new(),
            current_line: LineCtx::default(),
            codex_context_end: None,
            tail_start: 0,
            last_activity_ms: None,
            meta: TranscriptMeta::default(),
            tasks: tasks::Tasks::default(),
            background_tasks: Vec::new(),
            claude_bg_calls: HashSet::new(),
            running: HashMap::new(),
            codex_calls: HashMap::new(),
            waiting: VecDeque::new(),
            steps: Vec::new(),
        }
    }

    /// 正在读取的会话。
    #[must_use]
    pub fn session(&self) -> &Session {
        &self.session
    }

    /// 到目前为止的各项，最早的在前。
    #[must_use]
    pub fn items(&self) -> &[Arc<ChatItem>] {
        &self.items
    }

    /// 与 [`Transcript::items`] 一一对应的元数据列表（含字节偏移、消息编号、时间戳和活动窗口）。
    #[must_use]
    pub fn item_metas(&self) -> &[ItemMeta] {
        &self.metas
    }

    /// 较早的内容是否因为文件太长没有读取。
    #[must_use]
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// 最近一次有效的任务清单。
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        &self.tasks.rows
    }

    /// 当前跟踪的后台任务列表（运行中的优先展示，包含最近已结束的任务）。
    #[must_use]
    pub fn background_tasks(&self) -> &[BackgroundTask] {
        &self.background_tasks
    }

    /// 最近一次 Codex `turn_context` 在会话文件中的结束位置。即使选择没变，也能辨识新一轮。
    #[must_use]
    pub fn codex_context_end(&self) -> Option<u64> {
        self.codex_context_end
    }

    /// 会话当前的模型、思考强度、授权模式和上下文用量。
    #[must_use]
    pub fn meta(&self) -> &TranscriptMeta {
        &self.meta
    }

    /// 读取新增的内容，返回 [`Transcript::items`] 是否变化。文件变短时从头重新读取。
    ///
    /// # Errors
    ///
    /// 文件无法打开或读取时返回错误，已读取的内容保持不变。
    pub fn poll(&mut self) -> io::Result<bool> {
        if self.database.is_some() {
            return self.poll_database();
        }
        self.poll_tail(TAIL_BYTES)
    }

    /// 把文件读取范围向前扩一页。从完整记录开始重建工具调用和引用关系。
    ///
    /// # Errors
    ///
    /// 读取失败时保持原来的会话不变。
    pub fn load_earlier(&mut self) -> io::Result<bool> {
        if !self.truncated || self.database.is_some() {
            return Ok(false);
        }
        let len = std::fs::metadata(&self.session.path)?.len();
        let tail = len
            .saturating_sub(self.tail_start)
            .saturating_add(TAIL_BYTES);
        let mut next = Self::new(self.session.clone());
        next.poll_tail(tail)?;
        if next.offset < self.offset {
            return Ok(false);
        }
        *self = next;
        Ok(true)
    }

    /// 数据库有变化时重新读取，与原来相同的项沿用原来的指针。
    fn poll_database(&mut self) -> io::Result<bool> {
        let Some(database) = &mut self.database else {
            return Ok(false);
        };
        let Some(read) = database.poll(&self.session)? else {
            return Ok(false);
        };
        let mut fresh = Self {
            truncated: read.truncated,
            ..Self::new(Session {
                // 只借用解析的部分，不需要再连接数据库。
                path: PathBuf::new(),
                ..self.session.clone()
            })
        };
        for entry in read.entries {
            fresh.read_stored(entry);
        }
        // 只读取最近的一段时，开头的项会逐渐移出去。
        let shift = (fresh.items.first())
            .and_then(|first| self.items.iter().position(|old| old == first))
            .unwrap_or(0);
        for (new, old) in fresh.items.iter_mut().zip(self.items.iter().skip(shift)) {
            if new == old {
                *new = Arc::clone(old);
            }
        }
        let meta_changed = self.meta != fresh.meta;
        let changed = meta_changed
            || fresh.metas != self.metas
            || fresh.items.len() != self.items.len()
            || (fresh.items.iter().zip(&self.items)).any(|(a, b)| !Arc::ptr_eq(a, b));
        self.items = fresh.items;
        self.metas = fresh.metas;
        self.meta = fresh.meta;
        self.truncated = fresh.truncated;
        Ok(changed)
    }

    pub(crate) fn poll_tail(&mut self, tail: u64) -> io::Result<bool> {
        let mut file = File::open(&self.session.path)?;
        let len = file.metadata()?.len();
        let mut changed = false;
        let replaced = if len < self.offset {
            true
        } else if self.boundary.is_empty() {
            false
        } else {
            let mut buf = [0u8; 128];
            let last = &mut buf[..self.boundary.len()];
            file.seek(SeekFrom::Start(self.offset - last.len() as u64))?;
            file.read_exact(last)?;
            last != self.boundary.as_slice()
        };
        if replaced {
            changed = !self.items.is_empty() || self.truncated;
            *self = Self::new(self.session.clone());
        }
        if len == self.offset {
            return Ok(changed);
        }
        // 从中间读起时多读一个字节：它是换行时，读到的第一行就是完整的。
        let skip = self.offset == 0 && len > tail;
        let from = if skip { len - tail - 1 } else { self.offset };
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = Vec::new();
        file.take(len - from).read_to_end(&mut bytes)?;
        let start = if skip {
            match bytes.iter().position(|&b| b == b'\n') {
                Some(at) => at + 1,
                None => return Ok(changed),
            }
        } else {
            0
        };
        // 最后一行可能还没写完，留到下次。
        let Some(end) = bytes.iter().rposition(|&b| b == b'\n') else {
            return Ok(changed);
        };
        if self.offset == 0 {
            self.tail_start = from + start as u64;
        }
        self.truncated |= skip;
        if self.offset == 0 && !skip && self.session.agent == ChatAgent::Antigravity {
            self.read_history(bytes.get(..end).unwrap_or_default());
        }
        self.boundary.clear();
        self.boundary
            .extend_from_slice(&bytes[(end + 1).saturating_sub(128)..=end]);
        self.offset = from + end as u64 + 1;
        let mut cursor = from + start as u64;
        for line in bytes
            .get(start..end)
            .unwrap_or_default()
            .split(|&b| b == b'\n')
        {
            let line_start = cursor;
            let line_end = cursor + line.len() as u64;
            cursor = line_end + 1;
            if let Ok(line) = std::str::from_utf8(line)
                && let Some(json) = Json::parse(line)
            {
                self.current_line = LineCtx {
                    id: extract_entry_id(self.session.agent, &json, line_start),
                    timestamp_ms: extract_entry_timestamp(&json),
                    byte_offset: Some(line_start),
                    byte_end: Some(line_end),
                    step_index: json
                        .get("step_index")
                        .and_then(Json::as_number)
                        .map(|n| n as i64),
                };
                changed |= self.read_entry(&json);
                self.current_line = LineCtx::default();
            }
        }
        Ok(changed)
    }

    /// 处理一行；返回是否增加或改变了某一项。
    pub(crate) fn read_entry(&mut self, entry: &Json) -> bool {
        match self.session.agent {
            ChatAgent::Claude => self.read_claude(entry),
            ChatAgent::Codex => self.read_codex(entry),
            ChatAgent::Pi | ChatAgent::Omp => self.read_pi(entry),
            ChatAgent::Grok => self.read_grok(entry),
            ChatAgent::Antigravity => self.read_step(formats::Step::parse(entry)),
            // 内容在数据库里，见 `read_stored`。
            ChatAgent::OpenCode => false,
        }
    }

    fn read_claude(&mut self, entry: &Json) -> bool {
        let flag = |key: &str| entry.get(key).and_then(Json::as_bool) == Some(true);
        let mut meta_changed = self.read_claude_meta(entry);
        // 子 agent 的对话、写给模型的附加说明不属于对话。
        if flag("isSidechain") || flag("isMeta") && entry.get("subtype").is_none() {
            return meta_changed;
        }
        let content = entry.get("message").and_then(|m| m.get("content"));
        let item_changed = match entry.get("type").and_then(Json::as_str) {
            Some("user") if !flag("isCompactSummary") => match content {
                Some(Json::String(text)) => {
                    if text.contains("<task-notification>") {
                        self.handle_claude_task_notification(text)
                    } else {
                        self.push_user(text)
                    }
                }
                Some(Json::Array(blocks)) => {
                    let mut changed = false;
                    let mut images = 0usize;
                    let mut said_text = false;
                    for block in blocks {
                        changed |= match block.get("type").and_then(Json::as_str) {
                            Some("text") => {
                                let ok = (block.get("text").and_then(Json::as_str)).is_some_and(
                                    |text| {
                                        if text.contains("<task-notification>") {
                                            self.handle_claude_task_notification(text)
                                        } else {
                                            self.push_user(text)
                                        }
                                    },
                                );
                                said_text |= ok;
                                ok
                            }
                            Some("image") => {
                                images += 1;
                                false
                            }
                            Some("tool_result") => {
                                self.tasks.result(block, entry);
                                self.finish_tool(block, entry.get("toolUseResult"))
                            }
                            _ => false,
                        };
                    }
                    if images > 0 && !said_text {
                        let label = if images == 1 {
                            "[image]".to_owned()
                        } else {
                            format!("[{images} images]")
                        };
                        changed |= self.push(ChatItem::User(label));
                    }
                    changed
                }
                _ => false,
            },
            Some("assistant") => {
                let mut changed = false;
                for block in content.and_then(Json::as_array).unwrap_or_default() {
                    changed |= self.read_reply(block);
                }
                changed
            }
            // agent 忙时发出的消息在它读到时记成附件。
            Some("attachment") => {
                let queued = entry.get("attachment").filter(|a| {
                    a.get("type").and_then(Json::as_str) == Some("queued_command")
                        && a.get("commandMode").and_then(Json::as_str) == Some("prompt")
                });
                (queued.and_then(|a| a.get("prompt")).and_then(Json::as_str))
                    .is_some_and(|text| self.push_user(text))
            }
            Some("system")
                if entry.get("subtype").and_then(Json::as_str) == Some("compact_boundary") =>
            {
                meta_changed |= self.meta.context_tokens.take().is_some();
                self.push(ChatItem::Compacted)
            }
            _ => false,
        };
        meta_changed || item_changed
    }

    fn read_claude_meta(&mut self, entry: &Json) -> bool {
        let mut changed = false;
        let effort = entry
            .get("perTurnEffort")
            .or_else(|| entry.get("effort"))
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty());
        if let Some(effort) = effort {
            changed |= set_opt(&mut self.meta.effort, effort);
        }
        if let Some(mode) = entry
            .get("permissionMode")
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            changed |= set_opt(&mut self.meta.permission, mode);
        }
        let message = entry.get("message");
        let model = entry
            .get("requestedModel")
            .or_else(|| message.and_then(|m| m.get("model")))
            .and_then(Json::as_str)
            .filter(|s| !s.trim().is_empty() && *s != "<synthetic>");
        if let Some(model) = model {
            changed |= set_opt(&mut self.meta.model, model);
        }
        if let Some(usage) = message.and_then(|m| m.get("usage")) {
            let num = |k: &str| {
                usage
                    .get(k)
                    .and_then(Json::as_number)
                    .filter(|&v| v > 0.0)
                    .map_or(0, |v| v as u64)
            };
            let total = num("input_tokens")
                + num("cache_creation_input_tokens")
                + num("cache_read_input_tokens");
            if total > 0 {
                changed |= set_u64(&mut self.meta.context_tokens, total);
            }
        }
        changed
    }

    fn push(&mut self, item: ChatItem) -> bool {
        let is_user = matches!(&item, ChatItem::User(_));
        let is_activity = matches!(
            &item,
            ChatItem::Assistant(_)
                | ChatItem::Thinking(_)
                | ChatItem::Tool { .. }
                | ChatItem::Error(_)
        );
        let ts = self.current_line.timestamp_ms;
        let meta = ItemMeta {
            id: self.current_line.id.clone(),
            timestamp_ms: ts,
            byte_offset: self.current_line.byte_offset,
            byte_end: self.current_line.byte_end,
            activity_before_ms: is_user.then_some(self.last_activity_ms).flatten(),
            activity_after_ms: None,
            step_index: self.current_line.step_index,
            tool: None,
        };
        if is_activity && let Some(ts) = ts {
            self.last_activity_ms = Some(ts);
            for (prev_item, prev) in self.items.iter().zip(self.metas.iter_mut()).rev() {
                if !matches!(&**prev_item, ChatItem::User(_)) {
                    continue;
                }
                if prev.activity_after_ms.is_some() {
                    break;
                }
                prev.activity_after_ms = Some(ts);
            }
        }
        self.items.push(Arc::new(item));
        self.metas.push(meta);
        true
    }

    fn push_user(&mut self, text: &str) -> bool {
        match user_item(text) {
            Some(item) => self.push(item),
            None => false,
        }
    }

    fn push_thinking(&mut self, text: &str) -> bool {
        let text = text.trim();
        !text.is_empty() && self.push(ChatItem::Thinking(text.to_owned()))
    }

    fn read_reply(&mut self, block: &Json) -> bool {
        match block.get("type").and_then(Json::as_str) {
            Some("thinking") => self.push_thinking(
                block
                    .get("thinking")
                    .and_then(Json::as_str)
                    .unwrap_or_default(),
            ),
            Some("text") => {
                self.push_reply(block.get("text").and_then(Json::as_str).unwrap_or_default())
            }
            Some("tool_use") => {
                let name = block.get("name").and_then(Json::as_str).unwrap_or("?");
                let id = block.get("id").and_then(Json::as_str).unwrap_or_default();
                if let Some(input) = block.get("input") {
                    self.tasks.tool(name, id, input);
                    if !id.is_empty()
                        && input.get("run_in_background").and_then(Json::as_bool) == Some(true)
                    {
                        self.claude_bg_calls.insert(id.to_owned());
                    }
                }
                let changed = self.start_tool(id, name, tool_detail(block.get("input")));
                if let Some(input) = block.get("input") {
                    self.describe_call(ToolDetail::of_call(name, input));
                }
                changed
            }
            _ => false,
        }
    }

    fn finish_tool(&mut self, block: &Json, result: Option<&Json>) -> bool {
        let id = (block.get("tool_use_id").and_then(Json::as_str)).unwrap_or_default();
        let failed = block.get("is_error").and_then(Json::as_bool) == Some(true);
        let output = formats::content_text(block.get("content"));
        let is_bg = self.claude_bg_calls.remove(id)
            || result.is_some_and(|r| {
                r.get("isAsync").and_then(Json::as_bool) == Some(true)
                    || r.get("backgroundTaskId").is_some()
            });
        if is_bg && !failed {
            let bg_id = result
                .and_then(|r| {
                    ["backgroundTaskId", "taskId", "agentId"]
                        .iter()
                        .find_map(|k| r.get(k).and_then(Json::as_str))
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    output.lines().find_map(|line| {
                        let rest = line
                            .split_once("ID: ")
                            .or_else(|| line.split_once("task id: "))
                            .map(|(_, r)| r.trim())?;
                        let tok = rest.split_whitespace().next()?;
                        (!tok.is_empty())
                            .then(|| tok.trim_matches(|c| c == ',' || c == '.').to_owned())
                    })
                })
                .unwrap_or_else(|| id.to_owned());
            if let Some(at) = self.running.remove(id) {
                let (kind, title) = match self.items.get(at).map(Arc::as_ref) {
                    Some(ChatItem::Tool { name, detail, .. }) => (name.clone(), detail.clone()),
                    _ => ("Bash".to_owned(), String::new()),
                };
                if !bg_id.is_empty() {
                    self.running.insert(bg_id.clone(), at);
                }
                self.record_result_at(at, |detail| {
                    if let Some(result) = result {
                        detail.read_claude_result(result);
                    }
                    if !output.is_empty() {
                        detail.set_output(&output);
                    }
                });
                return self.start_background_task(bg_id, kind, title, output, Some(at));
            }
            if !bg_id.is_empty() {
                return self.start_background_task(
                    bg_id,
                    "Bash".to_owned(),
                    String::new(),
                    output,
                    None,
                );
            }
        }
        self.record_result(id, |detail| {
            if let Some(result) = result {
                detail.read_claude_result(result);
            }
            detail.set_output(&output);
        });
        self.end_tool(id, failed)
    }

    fn record_result_at(&mut self, at: usize, fill: impl FnOnce(&mut ToolDetail)) {
        if let Some(meta) = self.metas.get_mut(at) {
            fill(Arc::make_mut(meta.tool.get_or_insert_default()));
        }
    }

    fn start_background_task(
        &mut self,
        id: String,
        kind: String,
        title: String,
        detail: String,
        item_index: Option<usize>,
    ) -> bool {
        if let Some(existing) = self.background_tasks.iter_mut().find(|t| t.id == id) {
            let mut changed = existing.state != BackgroundTaskState::Running;
            existing.state = BackgroundTaskState::Running;
            if existing.kind.is_empty() && !kind.is_empty() {
                existing.kind = kind;
                changed = true;
            }
            if !title.is_empty() && existing.title != title {
                existing.title = title;
                changed = true;
            }
            if !detail.is_empty() && existing.detail != detail {
                existing.detail = detail;
                changed = true;
            }
            if item_index.is_some() && existing.item_index != item_index {
                existing.item_index = item_index;
                changed = true;
            }
            self.trim_background_tasks();
            return changed;
        }
        let task = BackgroundTask {
            id,
            kind,
            title,
            detail,
            state: BackgroundTaskState::Running,
            duration: None,
            exit_code: None,
            item_index,
        };
        self.background_tasks.push(task);
        self.trim_background_tasks();
        true
    }

    fn update_background_task_progress(
        &mut self,
        id: &str,
        duration: Option<String>,
        output: &str,
    ) -> bool {
        let mut changed = false;
        if let Some(&at) = self.running.get(id)
            && !output.is_empty()
        {
            self.record_result_at(at, |detail| detail.set_output(output));
            changed = true;
        }
        if let Some(existing) = self.background_tasks.iter_mut().find(|t| t.id == id) {
            if duration.is_some() && existing.duration != duration {
                existing.duration = duration;
                changed = true;
            }
            if !output.is_empty() && existing.detail != output {
                existing.detail = output.to_owned();
                changed = true;
            }
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_background_task(
        &mut self,
        id: &str,
        kind_fallback: &str,
        state: BackgroundTaskState,
        title_fallback: Option<&str>,
        duration: Option<String>,
        exit_code: Option<i64>,
        output: &str,
    ) -> bool {
        if let Some(at) = self.running.remove(id) {
            self.record_result_at(at, |detail| {
                if !output.is_empty() {
                    detail.set_output(output);
                }
                if exit_code.is_some() {
                    detail.exit_code = exit_code;
                }
            });
            self.settle_tool(at, state != BackgroundTaskState::Done);
        }
        if let Some(existing) = self.background_tasks.iter_mut().find(|t| t.id == id) {
            existing.state = state;
            if duration.is_some() {
                existing.duration = duration;
            }
            if exit_code.is_some() {
                existing.exit_code = exit_code;
            }
            if existing.title.is_empty()
                && let Some(title) = title_fallback.filter(|s| !s.is_empty())
            {
                existing.title = title.to_owned();
            }
        } else {
            let short = id.rsplit('/').next().unwrap_or(id);
            let title = title_fallback
                .filter(|s| !s.is_empty())
                .unwrap_or(short)
                .to_owned();
            self.background_tasks.push(BackgroundTask {
                id: id.to_owned(),
                kind: kind_fallback.to_owned(),
                title,
                detail: String::new(),
                state,
                duration,
                exit_code,
                item_index: None,
            });
        }
        self.trim_background_tasks();
        true
    }

    fn trim_background_tasks(&mut self) {
        const MAX_FINISHED: usize = 16;
        let finished = self
            .background_tasks
            .iter()
            .filter(|t| t.state != BackgroundTaskState::Running)
            .count();
        if finished <= MAX_FINISHED {
            return;
        }
        let mut drop = finished - MAX_FINISHED;
        self.background_tasks.retain(|t| {
            if drop > 0 && t.state != BackgroundTaskState::Running {
                drop -= 1;
                false
            } else {
                true
            }
        });
    }

    fn prune_background_after(&mut self, len: usize) {
        self.background_tasks
            .retain(|t| t.item_index.is_none_or(|at| at < len));
        self.running.retain(|_, at| *at < len);
    }

    fn handle_claude_task_notification(&mut self, text: &str) -> bool {
        let Some(body) = tag(text, "task-notification") else {
            return false;
        };
        let id = tag(body, "task-id").map(str::trim).unwrap_or_default();
        if id.is_empty() {
            return false;
        }
        let status = tag(body, "status")
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let state = match status.as_str() {
            "failed" | "error" | "killed" => BackgroundTaskState::Failed,
            "canceled" | "cancelled" | "stopped" => BackgroundTaskState::Canceled,
            _ => BackgroundTaskState::Done,
        };
        let summary = tag(body, "summary").map(str::trim);
        let result = tag(body, "result").map(str::trim).unwrap_or_default();
        self.finish_background_task(id, "Bash", state, summary, None, None, result)
    }

    /// 记下刚增加的工具调用的明细。
    fn describe_call(&mut self, detail: ToolDetail) {
        if detail != ToolDetail::default()
            && let Some(meta) = self.metas.last_mut()
        {
            meta.tool = Some(Arc::new(detail));
        }
    }

    /// 编号为 `id` 的工具调用有了结果，补上它的明细。在 [`Self::end_tool`] 之前调用。
    fn record_result(&mut self, id: &str, fill: impl FnOnce(&mut ToolDetail)) {
        let Some(meta) = (self.running.get(id)).and_then(|&at| self.metas.get_mut(at)) else {
            return;
        };
        fill(Arc::make_mut(meta.tool.get_or_insert_default()));
    }

    /// 增加一次编号为 `id` 的工具调用。
    fn start_tool(&mut self, id: &str, name: &str, detail: String) -> bool {
        if !id.is_empty() {
            self.running.insert(id.to_owned(), self.items.len());
        }
        self.push(ChatItem::Tool {
            name: name.to_owned(),
            detail,
            state: ToolState::Running,
        })
    }

    /// 编号为 `id` 的工具调用有了结果。
    fn end_tool(&mut self, id: &str, failed: bool) -> bool {
        (self.running.remove(id)).is_some_and(|at| self.settle_tool(at, failed))
    }

    fn settle_tool(&mut self, at: usize, failed: bool) -> bool {
        let Some(slot) = self.items.get_mut(at) else {
            return false;
        };
        if let ChatItem::Tool { state, .. } = Arc::make_mut(slot) {
            *state = if failed {
                ToolState::Failed
            } else {
                ToolState::Done
            };
        }
        true
    }

    /// 增加一条回复；`text` 为空时不增加。
    fn push_reply(&mut self, text: &str) -> bool {
        let text = text.trim();
        !text.is_empty() && self.push(ChatItem::Assistant(text.to_owned()))
    }
}

/// 提取一行记录的消息编号（用于 pi/omp 父链分叉及回退点标识）。
fn extract_entry_id(agent: ChatAgent, entry: &Json, byte_offset: u64) -> Option<String> {
    let raw = match agent {
        ChatAgent::Claude => entry.get("uuid"),
        ChatAgent::Codex => entry
            .get("id")
            .or_else(|| entry.get("payload").and_then(|p| p.get("id"))),
        ChatAgent::Pi | ChatAgent::Omp | ChatAgent::Grok | ChatAgent::OpenCode => entry.get("id"),
        ChatAgent::Antigravity => {
            return entry
                .get("step_index")
                .and_then(Json::as_number)
                .map(|n| format!("agy-{}", n as i64));
        }
    };
    raw.and_then(Json::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| Some(format!("off-{byte_offset}")))
}

/// 提取一行记录的时间戳（毫秒）。
fn extract_entry_timestamp(entry: &Json) -> Option<i64> {
    let raw = entry
        .get("timestamp")
        .or_else(|| entry.get("created_at"))
        .or_else(|| entry.get("payload").and_then(|p| p.get("timestamp")));
    match raw {
        Some(Json::String(s)) => parse_rfc3339_ms(s),
        Some(Json::Number(n)) if *n > 0.0 => {
            let v = *n as i64;
            Some(if v < 10_000_000_000 { v * 1_000 } else { v })
        }
        _ => None,
    }
}

fn set_opt(slot: &mut Option<String>, value: &str) -> bool {
    if slot.as_deref() == Some(value) {
        return false;
    }
    *slot = Some(value.to_owned());
    true
}

fn set_u64(slot: &mut Option<u64>, value: u64) -> bool {
    if *slot == Some(value) {
        return false;
    }
    *slot = Some(value);
    true
}

/// 把用户一方的一段文字变成对话中的一项；由 Claude Code 自动写入的内容返回 `None`。
fn user_item(text: &str) -> Option<ChatItem> {
    let text = without_reminders(text);
    let text = text.trim();
    if text.starts_with("[Request interrupted") {
        return Some(ChatItem::Interrupted);
    }
    // 斜杠命令记成 `<command-name>/x</command-name>…<command-args>…</command-args>`，两个标签的
    // 先后不固定。
    if text.starts_with("<command-") {
        let name = tag(text, "command-name")?.trim();
        let args = tag(text, "command-args").unwrap_or_default().trim();
        return Some(ChatItem::User(format!("{name} {args}").trim().to_owned()));
    }
    let automatic = ["<local-command-", "<task-notification", "<bash-"];
    if text.is_empty() || automatic.iter().any(|t| text.starts_with(t)) {
        return None;
    }
    Some(ChatItem::User(text.to_owned()))
}

/// 返回 `<name>` 与 `</name>` 之间的文字。
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{name}>"))?;
    Some(rest.split_once(&format!("</{name}>"))?.0)
}

/// 去掉 Claude Code 附在消息里的 `<system-reminder>` 段落。
fn without_reminders(text: &str) -> String {
    const OPEN: &str = "<system-reminder>";
    const CLOSE: &str = "</system-reminder>";
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let Some(len) = rest[start..].find(CLOSE) else {
            break;
        };
        out.push_str(&rest[..start]);
        rest = &rest[start + len + CLOSE.len()..];
    }
    out.push_str(rest);
    out
}

/// 工具参数中最能说明它在做什么的一项，只取一行。
fn tool_detail(input: Option<&Json>) -> String {
    const KEYS: &[&str] = &[
        "description",
        "file_path",
        "notebook_path",
        "command",
        "pattern",
        "path",
        "url",
        "query",
        "skill",
        "prompt",
    ];
    let value = input.and_then(|input| {
        (KEYS.iter())
            .filter_map(|key| input.get(key)?.as_str())
            .find(|value| !value.trim().is_empty())
    });
    one_line(value.unwrap_or_default())
}

/// `text` 的第一行，太长时截短。
fn one_line(text: &str) -> String {
    let line = text.trim().lines().next();
    line.unwrap_or_default().chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    pub(super) struct TempDir(pub(super) PathBuf);

    impl TempDir {
        pub(super) fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("winc-chat-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn append(path: &Path, text: &str) {
        let mut file = File::options()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    pub(super) fn items(t: &Transcript) -> Vec<ChatItem> {
        t.items().iter().map(|i| (**i).clone()).collect()
    }

    fn claude_file(path: PathBuf) -> Session {
        Session {
            agent: ChatAgent::Claude,
            id: "aaaa-1111".into(),
            path,
        }
    }

    pub(super) fn user(text: &str) -> ChatItem {
        ChatItem::User(text.into())
    }

    #[test]
    fn session_follows_the_pid_and_survives_a_torn_file() {
        let dir = TempDir::new("session");
        let sessions = dir.0.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let dirs = [dir.0.clone()];
        let file = sessions.join("42.json");
        std::fs::write(
            &file,
            r#"{"pid":42,"sessionId":"aaaa-1111","name":"a } \" b"}"#,
        )
        .unwrap();
        assert_eq!(claude_session(&dirs, 42).as_deref(), Some("aaaa-1111"));
        assert_eq!(claude_session(&dirs, 43), None);
        // `/clear` 之后换了会话，旧内容的末尾还留在文件里。
        std::fs::write(&file, r#"{"sessionId":"bbbb-2222","name":"}"}"}}"#).unwrap();
        assert_eq!(claude_session(&dirs, 42).as_deref(), Some("bbbb-2222"));
        // 编号会拼进路径，不接受别的字符。
        std::fs::write(&file, r#"{"sessionId":"../../etc/passwd"}"#).unwrap();
        assert_eq!(claude_session(&dirs, 42), None);
    }

    #[test]
    fn transcript_is_found_by_folder_or_by_scanning() {
        let dir = TempDir::new("find");
        let dirs = [dir.0.clone()];
        let folder = dir.0.join("projects/-Users-me-my-app");
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("aaaa-1111.jsonl");
        std::fs::write(&file, "").unwrap();
        let found = |cwd: &str| claude_transcript(&dirs, "aaaa-1111", Path::new(cwd));
        assert_eq!(found("/Users/me/my.app"), Some(file.clone()));
        assert_eq!(found("/elsewhere"), Some(file));
        assert_eq!(claude_transcript(&dirs, "cccc-3333", Path::new("/")), None);
    }

    #[test]
    fn reads_only_the_conversation() {
        let dir = TempDir::new("parse");
        let path = dir.0.join("a.jsonl");
        let lines = [
            r#"{"type":"user","message":{"content":"你好<system-reminder>x</system-reminder>"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"附加说明"}}"#,
            r#"{"type":"user","isSidechain":true,"message":{"content":"子 agent"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/review</command-name><command-args>12</command-args>"}}"#,
            r#"{"type":"user","message":{"content":"<local-command-stdout>ok</local-command-stdout>"}}"#,
            r#"{"type":"user","message":{"content":"<task-notification>done</task-notification>"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"嗯"},{"type":"text","text":"**好**"}]}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","commandMode":"prompt","prompt":"再快点"}}"#,
            r#"{"type":"system","subtype":"compact_boundary","isMeta":false}"#,
            r#"{"type":"user","isCompactSummary":true,"message":{"content":"摘要"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
            "不是 JSON",
        ];
        append(&path, &(lines.join("\n") + "\n"));
        let mut t = Transcript::new(claude_file(path));
        assert!(t.poll().unwrap());
        let expected = [
            user("你好"),
            user("/review 12"),
            ChatItem::Thinking("嗯".into()),
            ChatItem::Assistant("**好**".into()),
            user("再快点"),
            ChatItem::Compacted,
            ChatItem::Interrupted,
        ];
        assert_eq!(items(&t), expected);
        assert!(!t.poll().unwrap());
    }

    #[test]
    fn follows_appends_and_updates_tools_in_place() {
        let dir = TempDir::new("append");
        let path = dir.0.join("a.jsonl");
        append(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"跑测试\"}}\n",
        );
        let mut t = Transcript::new(claude_file(path.clone()));
        assert!(t.poll().unwrap());
        let first = Arc::clone(&t.items()[0]);

        // 写了一半的行等写完再读。
        let call = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo test\n-q"}}]}}"#;
        let (head, tail) = call.split_at(40);
        append(&path, head);
        assert!(!t.poll().unwrap());
        append(&path, &format!("{tail}\n"));
        assert!(t.poll().unwrap());
        let tool = |state| ChatItem::Tool {
            name: "Bash".into(),
            detail: "cargo test".into(),
            state,
        };
        assert_eq!(items(&t), [user("跑测试"), tool(ToolState::Running)]);

        append(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"is_error\":true}]}}\n",
        );
        assert!(t.poll().unwrap());
        assert_eq!(items(&t)[1], tool(ToolState::Failed));
        assert!(Arc::ptr_eq(&first, &t.items()[0]));

        // 文件被换成更短的：从头读。
        std::fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"新\"}}\n",
        )
        .unwrap();
        assert!(t.poll().unwrap());
        assert_eq!(items(&t), [user("新")]);
    }

    #[test]
    fn overwritten_file_never_appends_to_stale_rows() {
        let dir = TempDir::new("replaced");
        let path = dir.0.join("a.jsonl");
        let mut t = Transcript::new(claude_file(path.clone()));
        for value in ["old", "new", "replacement is much longer"] {
            std::fs::write(
                &path,
                format!(
                    r#"{{"type":"user","message":{{"content":"{value}"}}}}
"#
                ),
            )
            .unwrap();
            assert!(t.poll().unwrap());
            assert_eq!(items(&t), [user(value)]);
            assert!(!t.poll().unwrap());
        }
    }

    #[test]
    fn long_files_start_from_a_whole_line_near_the_end() {
        let dir = TempDir::new("tail");
        let path = dir.0.join("a.jsonl");
        let line =
            |n: usize| format!("{{\"type\":\"user\",\"message\":{{\"content\":\"第 {n} 条\"}}}}\n");
        for n in 0..5 {
            append(&path, &line(n));
        }
        let size = line(0).len() as u64;
        for (tail, first) in [(size * 2, 3), (size * 2 + 5, 3), (size * 2 - 5, 4)] {
            let mut t = Transcript::new(claude_file(path.clone()));
            assert!(t.poll_tail(tail).unwrap());
            assert!(t.truncated());
            assert_eq!(items(&t)[0], user(&format!("第 {first} 条")), "tail {tail}");
            assert!(t.load_earlier().unwrap());
            assert!(!t.truncated());
            assert_eq!(items(&t).len(), 5);
            assert_eq!(items(&t)[0], user("第 0 条"));
            assert!(!t.load_earlier().unwrap());
        }
    }

    #[test]
    fn claude_meta_usage_and_image_only_messages() {
        let dir = TempDir::new("claude-meta");
        let path = dir.0.join("a.jsonl");
        let lines = [
            r#"{"type":"user","permissionMode":"auto","effort":"high","message":{"content":[{"type":"image","source":{}}]}}"#,
            r#"{"type":"assistant","requestedModel":"claude-opus-4-6","message":{"model":"<synthetic>","usage":{"input_tokens":1000,"cache_creation_input_tokens":2000,"cache_read_input_tokens":317000},"content":[{"type":"text","text":"看了"}]}}"#,
        ];
        append(&path, &(lines.join("\n") + "\n"));
        let mut t = Transcript::new(claude_file(path.clone()));
        assert!(t.poll().unwrap());
        assert_eq!(
            items(&t),
            [user("[image]"), ChatItem::Assistant("看了".into())]
        );
        assert_eq!(
            t.meta(),
            &TranscriptMeta {
                model: Some("claude-opus-4-6".into()),
                effort: Some("high".into()),
                permission: Some("auto".into()),
                context_tokens: Some(320_000),
                context_window: None,
            }
        );
        // 压缩后清空上下文 token 计数。
        append(
            &path,
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\"}\n",
        );
        assert!(t.poll().unwrap());
        assert_eq!(t.meta().context_tokens, None);
    }

    #[test]
    fn parses_rfc3339_and_tracks_byte_offsets_and_activity_windows() {
        assert_eq!(
            parse_rfc3339_ms("2026-01-02T03:04:05Z"),
            Some(1_767_323_045_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2026-01-02T11:04:05.25+08:00"),
            Some(1_767_323_045_250)
        );
        assert_eq!(parse_rfc3339_ms("not-a-date"), None);

        let dir = TempDir::new("meta-offsets");
        let path = dir.0.join("s.jsonl");
        let l1 = r#"{"type":"user","uuid":"u1","timestamp":"2026-01-02T03:00:00Z","message":{"content":"你好"}}"#;
        let l2 = r#"{"type":"assistant","uuid":"a1","timestamp":"2026-01-02T03:00:10Z","message":{"content":[{"type":"text","text":"在的"}]}}"#;
        let l3 = r#"{"type":"user","uuid":"u2","timestamp":"2026-01-02T03:01:00Z","message":{"content":"第二步"}}"#;
        std::fs::write(&path, format!("{l1}\n{l2}\n{l3}\n")).unwrap();

        let mut t = Transcript::new(claude_file(path));
        assert!(t.poll().unwrap());
        let metas = t.item_metas();
        assert_eq!(metas.len(), t.items().len());
        assert_eq!(metas[0].id.as_deref(), Some("u1"));
        assert_eq!(metas[0].byte_offset, Some(0));
        assert_eq!(metas[0].byte_end, Some(l1.len() as u64));
        assert_eq!(metas[0].activity_before_ms, None);
        assert_eq!(metas[0].activity_after_ms, Some(1_767_322_810_000));

        assert_eq!(metas[2].id.as_deref(), Some("u2"));
        assert_eq!(
            metas[2].byte_offset,
            Some((l1.len() + 1 + l2.len() + 1) as u64)
        );
        assert_eq!(metas[2].activity_before_ms, Some(1_767_322_810_000));
        assert_eq!(metas[2].activity_after_ms, None);
    }

    #[test]
    fn claude_background_tool_and_task_notification_lifecycle() {
        let dir = TempDir::new("claude-bg");
        let path = dir.0.join("s.jsonl");
        let start = [
            r#"{"type":"user","message":{"content":"后台跑测试"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"call_1","name":"Bash","input":{"command":"cargo test","run_in_background":true}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call_1","content":"Running in background with ID: bg_42"}],"toolUseResult":{"isAsync":true,"backgroundTaskId":"bg_42"}}}"#,
        ];
        std::fs::write(&path, format!("{}\n", start.join("\n"))).unwrap();
        let mut t = Transcript::new(claude_file(path.clone()));
        assert!(t.poll().unwrap());
        assert_eq!(t.background_tasks().len(), 1);
        assert_eq!(t.background_tasks()[0].id, "bg_42");
        assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Running);
        assert!(matches!(
            t.items()[1].as_ref(),
            ChatItem::Tool {
                state: ToolState::Running,
                ..
            }
        ));

        append(
            &path,
            "{\"type\":\"user\",\"message\":{\"content\":\"<task-notification><task-id>bg_42</task-id><status>completed</status><summary>Tests passed</summary><result>ok 12 passed</result></task-notification>\"}}\n",
        );
        assert!(t.poll().unwrap());
        assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Done);
        assert!(matches!(
            t.items()[1].as_ref(),
            ChatItem::Tool {
                state: ToolState::Done,
                ..
            }
        ));
        assert_eq!(t.items().len(), 2);
    }
}
