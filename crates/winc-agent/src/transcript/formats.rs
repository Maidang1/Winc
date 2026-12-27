//! Claude Code 以外各种 agent 的对话格式。
//!
//! 工具名和参数换成 Claude Code 里对应的说法，界面只需要认识一套。

use winc_config::Json;

use super::{
    BackgroundTaskState, ChatItem, ToolDetail, ToolState, Transcript, database, one_line, set_opt,
    set_u64, tag, without_reminders,
};

fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or_default()
}

/// 消息内容里的文字：整段字符串，或其中类型以 `text` 结尾的各块。
pub(super) fn content_text(content: Option<&Json>) -> String {
    match content {
        Some(Json::String(text)) => text.clone(),
        Some(Json::Array(blocks)) => {
            let parts: Vec<&str> = (blocks.iter())
                .filter(|b| text(b, "type").ends_with("text"))
                .map(|b| text(b, "text"))
                .collect();
            parts.join("\n")
        }
        _ => String::new(),
    }
}

/// 参数里第一个不为空的文字，只取一行。
fn first(args: &Json, keys: &[&str]) -> String {
    let found = (keys.iter().map(|key| text(args, key))).find(|v| !v.trim().is_empty());
    one_line(found.unwrap_or_default())
}

/// 工具参数：对象，或写成文字的 JSON。
fn arguments(raw: Option<&Json>) -> Json {
    match raw {
        Some(Json::String(text)) => Json::parse(text).unwrap_or(Json::Null),
        Some(json) => json.clone(),
        None => Json::Null,
    }
}

/// 各 agent 的工具名 → Claude Code 里对应的工具名和参数摘要。
pub(super) fn tool(name: &str, args: &Json) -> (String, String) {
    const FILE: &[&str] = &["path", "filePath", "file_path", "target_file"];
    const COMMAND: &[&str] = &["description", "command", "cmd"];
    let (name, detail) = match name {
        "bash" | "shell" | "exec_command" | "container.exec" | "run_terminal_command" => {
            let command = args.get("command").and_then(Json::as_array);
            (
                "Bash",
                command.map_or_else(|| first(args, COMMAND), shell_line),
            )
        }
        "write_stdin" => ("Bash", first(args, &["chars"])),
        "read" | "read_file" | "view_image" => ("Read", first(args, FILE)),
        "write" => ("Write", first(args, FILE)),
        "edit" | "multiedit" | "search_replace" => {
            // omp 把要改的文件写在补丁的第一行：`[路径#校验]`。
            let head = first(args, &["input"]);
            let path = (head.strip_prefix('[')).and_then(|h| Some(h.split_once('#')?.0));
            let detail = first(args, FILE);
            let fallback = path.unwrap_or_default().to_owned();
            ("Edit", if detail.is_empty() { fallback } else { detail })
        }
        "apply_patch" | "patch" => ("Edit", patched_file(args)),
        "grep" => ("Grep", first(args, &["pattern", "query"])),
        "glob" | "find" => ("Glob", first(args, &["pattern", "query", "path"])),
        "list" | "ls" | "list_dir" => ("LS", first(args, &["path", "target_directory"])),
        "webfetch" | "web_fetch" => ("WebFetch", first(args, &["url"])),
        "websearch" | "web_search" => ("WebSearch", first(args, &["query"])),
        "todowrite" | "todo_write" | "todo" | "update_plan" => ("TodoWrite", String::new()),
        "task" | "spawn_agent" | "spawn_subagent" => {
            ("Agent", first(args, &["description", "message", "prompt"]))
        }
        other => return (other.to_owned(), super::tool_detail(Some(args))),
    };
    (name.to_owned(), detail)
}

/// 命令的参数列表；`["bash", "-lc", "命令"]` 只取命令。
fn shell_line(argv: &[Json]) -> String {
    let argv: Vec<&str> = argv.iter().filter_map(Json::as_str).collect();
    match argv.as_slice() {
        [shell, flag, rest @ ..]
            if !rest.is_empty() && shell.ends_with("sh") && flag.starts_with('-') =>
        {
            one_line(&rest.join(" "))
        }
        all => one_line(&all.join(" ")),
    }
}

/// 补丁修改的第一个文件。
fn patched_file(args: &Json) -> String {
    let patch = ["input", "patch", "patchText"].map(|key| text(args, key));
    patched_in(
        patch
            .into_iter()
            .find(|p| !p.is_empty())
            .unwrap_or_default(),
    )
}

fn patched_in(patch: &str) -> String {
    let file = patch.lines().find_map(|line| {
        let rest = line.strip_prefix("*** ")?;
        let (kind, file) = rest.split_once(" File: ")?;
        matches!(kind, "Update" | "Add" | "Delete").then_some(file)
    });
    one_line(file.unwrap_or_default())
}

// ---- Codex ----

/// 需要根据后续输出判断是否为后台任务的 Codex 工具调用。
#[derive(Debug, Clone)]
pub(super) enum CodexCall {
    ExecCommand,
    WriteStdin {
        session_id: String,
    },
    ExecScript {
        spawns_agent: bool,
    },
    WaitCell {
        cell_id: String,
    },
    SpawnAgent {
        task_name: Option<String>,
        summary: String,
    },
    ListAgents,
    WaitAgent,
    CloseAgent {
        target: String,
    },
}

fn codex_json_id(args: &Json, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match args.get(key)? {
        Json::String(s) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_owned())
        }
        Json::Number(n) if n.is_finite() => Some(format!("{}", *n as i64)),
        _ => None,
    })
}

fn format_seconds(secs: f64) -> Option<String> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    if secs < 0.1 {
        return Some("<1s".to_owned());
    }
    if secs < 1.0 {
        return Some(format!("{secs:.1}s"));
    }
    if secs < 60.0 {
        return Some(format!("{}s", secs.round() as u64));
    }
    let total = secs.round() as u64;
    let mins = total / 60;
    let rem = total % 60;
    if rem == 0 {
        Some(format!("{mins}m"))
    } else {
        Some(format!("{mins}m {rem}s"))
    }
}

fn codex_wall_time(text: &str) -> Option<String> {
    text.lines().take(6).find_map(|line| {
        let rest = line
            .strip_prefix("Wall time: ")
            .or_else(|| line.strip_prefix("Wall time "))?;
        let num = rest.split(" second").next()?.trim();
        let secs = num.parse::<f64>().ok()?;
        format_seconds(secs)
    })
}

fn codex_output_body(text: &str) -> &str {
    text.split_once("\nOutput:\n")
        .map_or_else(|| text.trim(), |(_, body)| body.trim())
}

fn codex_pty_session_id(text: &str) -> Option<String> {
    text.lines().take(6).find_map(|line| {
        let rest = line.strip_prefix("Process running with session ID ")?;
        let tok = rest.split_whitespace().next()?;
        (!tok.is_empty()).then(|| tok.to_owned())
    })
}

fn codex_pty_exit_code(text: &str) -> Option<i64> {
    text.lines().take(6).find_map(|line| {
        let rest = line
            .strip_prefix("Process exited with code ")
            .or_else(|| line.strip_prefix("Exit code: "))?;
        rest.trim().parse::<i64>().ok()
    })
}

fn codex_script_cell_id(text: &str) -> Option<String> {
    let line = text.lines().next()?;
    let rest = line.strip_prefix("Script running with cell ID ")?;
    let tok = rest.split_whitespace().next()?;
    (!tok.is_empty()).then(|| tok.to_owned())
}

fn codex_script_inner(body: &str) -> (Option<i64>, Option<String>, String) {
    let trimmed = body.trim();
    if trimmed.starts_with('{')
        && let Some(json) = Json::parse(trimmed)
        && (json.get("exit_code").is_some()
            || json.get("output").is_some()
            || json.get("wall_time_seconds").is_some())
    {
        let exit_code = json
            .get("exit_code")
            .and_then(Json::as_number)
            .filter(|n| n.is_finite())
            .map(|n| n as i64);
        let duration = json
            .get("wall_time_seconds")
            .and_then(Json::as_number)
            .and_then(format_seconds);
        let output = json
            .get("output")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        return (exit_code, duration, output);
    }
    (None, None, trimmed.to_owned())
}

fn codex_subagent_status(val: &Json) -> Option<(BackgroundTaskState, String)> {
    match val {
        Json::Object(map) => {
            if let Some(res) = map.get("completed") {
                let text = res.as_str().unwrap_or_default().trim().to_owned();
                Some((BackgroundTaskState::Done, text))
            } else if let Some(res) = map
                .get("errored")
                .or_else(|| map.get("failed"))
                .or_else(|| map.get("error"))
            {
                let text = res.as_str().unwrap_or_default().trim().to_owned();
                Some((BackgroundTaskState::Failed, text))
            } else if let Some(res) = map
                .get("interrupted")
                .or_else(|| map.get("canceled"))
                .or_else(|| map.get("cancelled"))
                .or_else(|| map.get("shutdown"))
            {
                let text = res.as_str().unwrap_or_default().trim().to_owned();
                Some((BackgroundTaskState::Canceled, text))
            } else {
                None
            }
        }
        Json::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "completed" | "done" => Some((BackgroundTaskState::Done, String::new())),
            "errored" | "failed" | "error" => Some((BackgroundTaskState::Failed, String::new())),
            "interrupted" | "canceled" | "cancelled" | "shutdown" => {
                Some((BackgroundTaskState::Canceled, String::new()))
            }
            _ => None,
        },
        _ => None,
    }
}

fn codex_extract_spawned_agents(output: &str) -> Vec<(String, String)> {
    let mut agents: Vec<(String, String)> = Vec::new();
    let mut push_unique = |id: String, title: String| {
        if !id.is_empty() && !agents.iter().any(|(existing, _)| existing == &id) {
            agents.push((id, title));
        }
    };
    for line in codex_output_body(output).lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
            continue;
        }
        let Some(json) = Json::parse(trimmed) else {
            continue;
        };
        match json {
            Json::Array(arr) if arr.len() == 2 => {
                let label = arr[0].as_str().unwrap_or_default().trim();
                let obj = &arr[1];
                let agent_id = text(obj, "agent_id").trim();
                if !agent_id.is_empty() {
                    let nick = text(obj, "nickname").trim();
                    let title = match (nick.is_empty(), label.is_empty()) {
                        (false, false) => format!("{nick}: {label}"),
                        (false, true) => nick.to_owned(),
                        (true, false) => label.to_owned(),
                        (true, true) => agent_id.to_owned(),
                    };
                    push_unique(agent_id.to_owned(), title);
                }
            }
            Json::Object(_) => {
                let agent_id = text(&json, "agent_id").trim();
                if !agent_id.is_empty() {
                    let nick = text(&json, "nickname").trim();
                    let title = if nick.is_empty() { agent_id } else { nick };
                    push_unique(agent_id.to_owned(), title.to_owned());
                } else {
                    let task_name = text(&json, "task_name").trim();
                    if !task_name.is_empty() {
                        let short = task_name.rsplit('/').next().unwrap_or(task_name);
                        push_unique(task_name.to_owned(), short.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    agents
}

/// Codex 自己写进对话的说明：`<environment_context>…</environment_context>` 之类。
fn codex_context(text: &str) -> bool {
    // 用户也会粘贴 HTML 或 XML；只过滤已知的、独占整条消息的上下文。
    let text = text.trim();
    [
        "environment_context",
        "permissions_instructions",
        "turn_aborted",
        "subagent_notification",
    ]
    .iter()
    .any(|tag| text.starts_with(&format!("<{tag}>")) && text.ends_with(&format!("</{tag}>")))
        || text.starts_with("# AGENTS.md instructions")
        || text.starts_with("The following is the Codex agent history")
}

/// 去掉 `<oai-mem-citation>…</oai-mem-citation>`，Codex 自己的界面也不显示它。
fn without_citations(text: &str) -> String {
    const OPEN: &str = "<oai-mem-citation>";
    const CLOSE: &str = "</oai-mem-citation>";
    let mut out = text.to_owned();
    while let Some(start) = out.find(OPEN) {
        let Some(len) = out[start..].find(CLOSE) else {
            break;
        };
        out.replace_range(start..start + len + CLOSE.len(), "");
    }
    out
}

/// 工具输出是否表示失败：开头几行写着退出码，或者是带 `metadata.exit_code` 的 JSON。
fn codex_failed(output: Option<&Json>) -> bool {
    let text = content_text(output);
    if text.starts_with('{')
        && let Some(json) = Json::parse(&text)
        && let Some(code) = json.get("metadata").and_then(|m| m.get("exit_code"))
    {
        return code.as_number().is_some_and(|code| code != 0.0);
    }
    if text.starts_with("Script failed") {
        return true;
    }
    text.lines().take(6).any(|line| {
        let code = (line.strip_prefix("Exit code: "))
            .or_else(|| line.strip_prefix("Process exited with code "));
        code.and_then(|c| c.trim().parse::<i64>().ok())
            .is_some_and(|c| c != 0)
    })
}

/// 「代码模式」的调用是一段脚本：显示其中第一条命令、第一个改动的文件或第一个工具。
fn codex_script(script: &str) -> (String, String) {
    if script.contains("tools.exec_command") {
        let command = script_command(script).unwrap_or_default();
        return ("Bash".into(), one_line(&command));
    }
    if script.contains("tools.apply_patch") {
        return ("Edit".into(), patched_in(&script.replace("\\n", "\n")));
    }
    let called = script.split_once("tools.").map(|(_, rest)| {
        let end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        &rest[..end.unwrap_or(rest.len())]
    });
    match called.filter(|name| !name.is_empty()) {
        Some(name) => tool(name, &Json::Null),
        None => ("exec".into(), one_line(script)),
    }
}

/// 「代码模式」脚本的明细，与 [`codex_script`] 取的是同一条命令。
fn script_detail(name: &str, script: &str) -> ToolDetail {
    let mut detail = ToolDetail::default();
    if script.contains("tools.exec_command") {
        detail.set_command(&script_command(script).unwrap_or_default());
    } else if name == "Edit" {
        detail.read_patch(&script.replace("\\n", "\n"));
    } else {
        detail.set_command(script);
    }
    detail
}

/// 脚本里第一条命令。
fn script_command(script: &str) -> Option<String> {
    let (_, rest) = script.split_once("cmd")?;
    let rest = rest.trim_start_matches(['"', '\'']).trim_start();
    quoted(rest.strip_prefix(':')?.trim_start())
}

/// 开头的一个字符串字面量的内容。
fn quoted(text: &str) -> Option<String> {
    let mut chars = text.chars();
    let quote = chars.next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let mut out = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            c if c == quote => return Some(out),
            c => out.push(c),
        }
    }
    None
}

impl Transcript {
    /// Codex 的 rollout：每行一个 Responses API 的条目。
    pub(super) fn read_codex(&mut self, entry: &Json) -> bool {
        let Some(item) = entry.get("payload") else {
            return false;
        };
        let id = text(item, "call_id");
        match (text(entry, "type"), text(item, "type")) {
            ("turn_context", _) => {
                self.codex_context_end = self.current_line.byte_end;
                let mut changed = false;
                let model = text(item, "model");
                if !model.is_empty() {
                    changed |= set_opt(&mut self.meta.model, model);
                }
                let effort = text(item, "effort");
                if !effort.is_empty() {
                    changed |= set_opt(&mut self.meta.effort, effort);
                }
                let approval = text(item, "approval_policy");
                let sandbox = item.get("sandbox_policy").map_or("", |s| text(s, "type"));
                let perm = match (approval, sandbox) {
                    ("never", "danger-full-access") => Some("bypassPermissions"),
                    (_, "read-only") => Some("read-only"),
                    _ if text(item, "approvals_reviewer") == "guardian_subagent" => Some("auto"),
                    (p, _) if !p.is_empty() => Some(p),
                    _ => None,
                };
                if let Some(perm) = perm {
                    changed |= set_opt(&mut self.meta.permission, perm);
                }
                changed
            }
            ("event_msg", "token_count") => {
                let mut changed = false;
                if let Some(info) = item.get("info") {
                    let tokens = info
                        .get("last_token_usage")
                        .and_then(|u| {
                            u.get("input_tokens")
                                .or_else(|| u.get("total_tokens"))
                                .and_then(Json::as_number)
                        })
                        .filter(|&v| v > 0.0)
                        .map(|v| v as u64);
                    if let Some(tokens) = tokens {
                        changed |= set_u64(&mut self.meta.context_tokens, tokens);
                    }
                    let window = info
                        .get("model_context_window")
                        .and_then(Json::as_number)
                        .filter(|&v| v > 0.0)
                        .map(|v| v as u64);
                    if let Some(window) = window {
                        changed |= set_u64(&mut self.meta.context_window, window);
                    }
                }
                changed
            }
            ("compacted", _) => {
                let _ = self.meta.context_tokens.take();
                self.push(ChatItem::Compacted)
            }
            ("response_item", "reasoning") => {
                let lines: Vec<String> = item
                    .get("summary")
                    .and_then(Json::as_array)
                    .unwrap_or_default()
                    .iter()
                    .map(|s| text(s, "text").trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                !lines.is_empty() && self.push_thinking(&lines.join("\n"))
            }
            ("event_msg", "plan_update" | "plan_updated" | "update_plan") => {
                self.tasks.tool("update_plan", id, item);
                true
            }
            ("event_msg", "turn_aborted") => {
                self.drop_running();
                self.push(ChatItem::Interrupted)
            }
            ("event_msg", "error") => {
                let error = one_line(text(item, "message"));
                !error.is_empty() && self.push(ChatItem::Error(error))
            }
            ("response_item", "message") => {
                let said = content_text(item.get("content"));
                match text(item, "role") {
                    "user" => {
                        let trimmed = said.trim();
                        if trimmed.starts_with("<subagent_notification>")
                            && trimmed.ends_with("</subagent_notification>")
                        {
                            self.handle_codex_subagent_notification(trimmed)
                        } else if !codex_context(&said) {
                            !trimmed.is_empty() && self.push(ChatItem::User(trimmed.to_owned()))
                        } else {
                            false
                        }
                    }
                    "assistant" => self.push_reply(&without_citations(&said)),
                    _ => false,
                }
            }
            ("response_item", "agent_message") => {
                let author = text(item, "author").trim();
                if author.is_empty() {
                    return false;
                }
                let said = content_text(item.get("content"));
                let is_final = said
                    .lines()
                    .take(3)
                    .any(|line| line.trim() == "Message Type: FINAL_ANSWER");
                if !is_final {
                    return false;
                }
                let payload = said
                    .split_once("\nPayload:\n")
                    .map_or_else(|| said.trim(), |(_, p)| p.trim());
                let short = author.rsplit('/').next().unwrap_or(author);
                let bg_id = format!("codex-agent:{author}");
                self.finish_background_task(
                    &bg_id,
                    "Agent",
                    BackgroundTaskState::Done,
                    Some(short),
                    None,
                    None,
                    payload,
                )
            }
            // `wait` 只是等待还在运行的脚本单元，不单独占一条工具项。
            ("response_item", "function_call") if text(item, "name") == "wait" => {
                let args = arguments(item.get("arguments"));
                if !id.is_empty()
                    && let Some(cell_id) = codex_json_id(&args, &["cell_id"])
                {
                    self.codex_calls
                        .insert(id.to_owned(), CodexCall::WaitCell { cell_id });
                }
                false
            }
            ("response_item", "function_call") => {
                let raw_name = text(item, "name");
                let args = arguments(item.get("arguments"));
                if !id.is_empty() {
                    let tracked = match raw_name {
                        "exec_command" => Some(CodexCall::ExecCommand),
                        "write_stdin" => codex_json_id(&args, &["session_id"])
                            .map(|session_id| CodexCall::WriteStdin { session_id }),
                        "spawn_agent" | "spawn_subagent" => {
                            let task_name = {
                                let t = text(&args, "task_name").trim();
                                (!t.is_empty()).then(|| t.to_owned())
                            };
                            let summary = first(&args, &["description", "message", "prompt"]);
                            Some(CodexCall::SpawnAgent { task_name, summary })
                        }
                        "list_agents" => Some(CodexCall::ListAgents),
                        "wait_agent" => Some(CodexCall::WaitAgent),
                        "close_agent" => {
                            codex_json_id(&args, &["id", "agent_id", "target", "task_name"])
                                .map(|target| CodexCall::CloseAgent { target })
                        }
                        _ => None,
                    };
                    if let Some(tracked) = tracked {
                        self.codex_calls.insert(id.to_owned(), tracked);
                    }
                }
                self.tasks.tool(raw_name, id, &args);
                let (name, detail) = tool(raw_name, &args);
                let changed = self.start_tool(id, &name, detail);
                self.describe_call(ToolDetail::of_call(&name, &args));
                changed
            }
            ("response_item", "custom_tool_call") => {
                let raw_name = text(item, "name");
                if raw_name == "exec" && !id.is_empty() {
                    self.codex_calls.insert(
                        id.to_owned(),
                        CodexCall::ExecScript {
                            spawns_agent: text(item, "input").contains("spawn_agent"),
                        },
                    );
                }
                let (name, detail) = match raw_name {
                    "exec" => codex_script(text(item, "input")),
                    name => tool(name, item),
                };
                let changed = self.start_tool(id, &name, detail);
                self.describe_call(match raw_name {
                    "exec" => script_detail(&name, text(item, "input")),
                    _ => ToolDetail::of_call(&name, item),
                });
                changed
            }
            ("response_item", "local_shell_call") => {
                let command = item.get("action").and_then(|a| a.get("command"));
                let argv = command.and_then(Json::as_array).unwrap_or_default();
                let changed = self.start_tool(id, "Bash", shell_line(argv));
                if let Some(action) = item.get("action") {
                    self.describe_call(ToolDetail::of_call("Bash", action));
                }
                if text(item, "status") == "completed" {
                    self.end_tool(id, false);
                }
                changed
            }
            ("response_item", "web_search_call") => {
                let query = (item.get("action")).map(|a| first(a, &["query", "url"]));
                self.push(ChatItem::Tool {
                    name: "WebSearch".into(),
                    detail: query.unwrap_or_default(),
                    state: ToolState::Done,
                })
            }
            ("response_item", "function_call_output" | "custom_tool_call_output") => {
                let tracked = self.codex_calls.remove(id);
                self.finish_codex_call(id, tracked, item.get("output"))
            }
            _ => false,
        }
    }

    fn handle_codex_subagent_notification(&mut self, said: &str) -> bool {
        let Some(body) = tag(said, "subagent_notification") else {
            return false;
        };
        let Some(json) = Json::parse(body.trim()) else {
            return false;
        };
        let agent_id = ["agent_path", "agent_id", "task_name"]
            .iter()
            .map(|k| text(&json, k).trim())
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        if agent_id.is_empty() {
            return false;
        }
        let Some(status) = json.get("status") else {
            return false;
        };
        let Some((state, result)) = codex_subagent_status(status) else {
            return false;
        };
        let short = agent_id.rsplit('/').next().unwrap_or(agent_id);
        let bg_id = format!("codex-agent:{agent_id}");
        self.finish_background_task(&bg_id, "Agent", state, Some(short), None, None, &result)
    }

    fn tool_kind_and_title(&self, at: usize) -> (String, String) {
        match self.items.get(at).map(std::sync::Arc::as_ref) {
            Some(ChatItem::Tool { name, detail, .. }) => (name.clone(), detail.clone()),
            _ => ("Bash".to_owned(), String::new()),
        }
    }

    fn finish_codex_call(
        &mut self,
        id: &str,
        tracked: Option<CodexCall>,
        raw_output: Option<&Json>,
    ) -> bool {
        let output = content_text(raw_output);
        let failed = codex_failed(raw_output);
        match tracked {
            Some(CodexCall::WaitCell { cell_id }) => {
                let bg_id = format!("codex-cell:{cell_id}");
                let fallback_title = format!("cell {cell_id}");
                let first_line = output.lines().next().unwrap_or_default();
                let body = codex_output_body(&output);
                if first_line.starts_with("Script running with cell ID ") {
                    if self.background_tasks.iter().any(|t| t.id == bg_id) {
                        self.update_background_task_progress(&bg_id, codex_wall_time(&output), body)
                    } else {
                        self.start_background_task(
                            bg_id,
                            "Bash".to_owned(),
                            fallback_title,
                            body.to_owned(),
                            None,
                        )
                    }
                } else if first_line.starts_with("Script completed") {
                    let (inner_code, inner_dur, clean_out) = codex_script_inner(body);
                    let duration = inner_dur.or_else(|| codex_wall_time(&output));
                    let state = if inner_code.is_some_and(|c| c != 0) {
                        BackgroundTaskState::Failed
                    } else {
                        BackgroundTaskState::Done
                    };
                    let cell_item_index = self
                        .background_tasks
                        .iter()
                        .find(|t| t.id == bg_id)
                        .and_then(|t| t.item_index);
                    let mut changed = self.finish_background_task(
                        &bg_id,
                        "Bash",
                        state,
                        Some(&fallback_title),
                        duration,
                        inner_code,
                        &clean_out,
                    );
                    if output.contains("\"agent_id\"") {
                        for (agent_id, title) in codex_extract_spawned_agents(&output) {
                            changed |= self.start_background_task(
                                format!("codex-agent:{agent_id}"),
                                "Agent".to_owned(),
                                title,
                                String::new(),
                                cell_item_index,
                            );
                        }
                    }
                    changed
                } else if first_line.starts_with("Script failed") {
                    self.finish_background_task(
                        &bg_id,
                        "Bash",
                        BackgroundTaskState::Failed,
                        Some(&fallback_title),
                        codex_wall_time(&output),
                        None,
                        body,
                    )
                } else if first_line.starts_with("Script terminated") {
                    self.finish_background_task(
                        &bg_id,
                        "Bash",
                        BackgroundTaskState::Canceled,
                        Some(&fallback_title),
                        codex_wall_time(&output),
                        None,
                        body,
                    )
                } else {
                    false
                }
            }
            Some(CodexCall::ExecScript { spawns_agent }) => {
                if let Some(cell_id) = codex_script_cell_id(&output) {
                    let bg_id = format!("codex-cell:{cell_id}");
                    let body = codex_output_body(&output);
                    if let Some(at) = self.running.remove(id) {
                        let (kind, title) = self.tool_kind_and_title(at);
                        let title = if title.is_empty() {
                            format!("cell {cell_id}")
                        } else {
                            title
                        };
                        self.running.insert(bg_id.clone(), at);
                        if !body.is_empty() {
                            self.record_result_at(at, |detail| detail.set_output(body));
                        }
                        return self.start_background_task(
                            bg_id,
                            kind,
                            title,
                            body.to_owned(),
                            Some(at),
                        );
                    }
                    return self.start_background_task(
                        bg_id,
                        "Bash".to_owned(),
                        format!("cell {cell_id}"),
                        body.to_owned(),
                        None,
                    );
                }
                let at = self.running.get(id).copied();
                self.record_result(id, |detail| detail.set_output(&output));
                let mut changed = self.end_tool(id, failed);
                if spawns_agent && !failed {
                    for (agent_id, title) in codex_extract_spawned_agents(&output) {
                        changed |= self.start_background_task(
                            format!("codex-agent:{agent_id}"),
                            "Agent".to_owned(),
                            title,
                            String::new(),
                            at,
                        );
                    }
                }
                changed
            }
            Some(CodexCall::ExecCommand) => {
                if let Some(sid) = codex_pty_session_id(&output) {
                    let bg_id = format!("codex-session:{sid}");
                    let body = codex_output_body(&output);
                    if let Some(at) = self.running.remove(id) {
                        let (_, title) = self.tool_kind_and_title(at);
                        let title = if title.is_empty() {
                            format!("session {sid}")
                        } else {
                            title
                        };
                        self.running.insert(bg_id.clone(), at);
                        if !body.is_empty() {
                            self.record_result_at(at, |detail| detail.set_output(body));
                        }
                        return self.start_background_task(
                            bg_id,
                            "Bash".to_owned(),
                            title,
                            body.to_owned(),
                            Some(at),
                        );
                    }
                    return self.start_background_task(
                        bg_id,
                        "Bash".to_owned(),
                        format!("session {sid}"),
                        body.to_owned(),
                        None,
                    );
                }
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, failed)
            }
            Some(CodexCall::WriteStdin { session_id }) => {
                self.record_result(id, |detail| detail.set_output(&output));
                let mut changed = self.end_tool(id, failed);
                let running_sid = codex_pty_session_id(&output);
                let sid = running_sid.clone().unwrap_or(session_id);
                let bg_id = format!("codex-session:{sid}");
                let body = codex_output_body(&output);
                let wall = codex_wall_time(&output);
                if running_sid.is_some() {
                    changed |= if self.background_tasks.iter().any(|t| t.id == bg_id) {
                        self.update_background_task_progress(&bg_id, wall, body)
                    } else {
                        self.start_background_task(
                            bg_id,
                            "Bash".to_owned(),
                            format!("session {sid}"),
                            body.to_owned(),
                            None,
                        )
                    };
                } else if let Some(code) = codex_pty_exit_code(&output) {
                    let state = if code == 0 {
                        BackgroundTaskState::Done
                    } else {
                        BackgroundTaskState::Failed
                    };
                    changed |= self.finish_background_task(
                        &bg_id,
                        "Bash",
                        state,
                        Some(&format!("session {sid}")),
                        wall,
                        Some(code),
                        body,
                    );
                } else if (output.contains("Unknown session ID")
                    || output.contains("No running session"))
                    && self
                        .background_tasks
                        .iter()
                        .any(|t| t.id == bg_id && t.state == BackgroundTaskState::Running)
                {
                    changed |= self.finish_background_task(
                        &bg_id,
                        "Bash",
                        BackgroundTaskState::Done,
                        Some(&format!("session {sid}")),
                        wall,
                        None,
                        body,
                    );
                }
                changed
            }
            Some(CodexCall::SpawnAgent { task_name, summary }) => {
                if !failed
                    && let Some(json) = Json::parse(output.trim())
                {
                    let spawned = {
                        let agent_id = text(&json, "agent_id").trim();
                        if !agent_id.is_empty() {
                            let nick = text(&json, "nickname").trim();
                            let title = match (nick.is_empty(), summary.is_empty()) {
                                (false, false) => format!("{nick}: {summary}"),
                                (false, true) => nick.to_owned(),
                                (true, false) => summary.clone(),
                                (true, true) => agent_id.to_owned(),
                            };
                            Some((format!("codex-agent:{agent_id}"), title))
                        } else {
                            let path = text(&json, "task_name").trim();
                            if !path.is_empty() {
                                let short = task_name
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| path.rsplit('/').next().unwrap_or(path));
                                let title = if summary.is_empty() {
                                    short.to_owned()
                                } else {
                                    format!("{short}: {summary}")
                                };
                                Some((format!("codex-agent:{path}"), title))
                            } else {
                                None
                            }
                        }
                    };
                    if let Some((bg_id, title)) = spawned {
                        let at = self.running.remove(id);
                        if let Some(at) = at {
                            self.running.insert(bg_id.clone(), at);
                            self.record_result_at(at, |detail| detail.set_output(&output));
                        }
                        return self.start_background_task(
                            bg_id,
                            "Agent".to_owned(),
                            title,
                            summary,
                            at,
                        );
                    }
                }
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, failed)
            }
            Some(CodexCall::ListAgents) => {
                self.record_result(id, |detail| detail.set_output(&output));
                let mut changed = self.end_tool(id, failed);
                if !failed
                    && let Some(json) = Json::parse(codex_output_body(&output))
                    && let Some(agents) = json.get("agents").and_then(Json::as_array)
                {
                    for agent in agents {
                        let name = text(agent, "agent_name").trim();
                        if name.is_empty() || name == "/root" {
                            continue;
                        }
                        let bg_id = format!("codex-agent:{name}");
                        let Some(status) = agent.get("agent_status") else {
                            continue;
                        };
                        if let Some((state, res)) = codex_subagent_status(status) {
                            if self
                                .background_tasks
                                .iter()
                                .any(|t| t.id == bg_id && t.state == BackgroundTaskState::Running)
                            {
                                let short = name.rsplit('/').next().unwrap_or(name);
                                changed |= self.finish_background_task(
                                    &bg_id,
                                    "Agent",
                                    state,
                                    Some(short),
                                    None,
                                    None,
                                    &res,
                                );
                            }
                        } else if status.as_str() == Some("running")
                            && !self.background_tasks.iter().any(|t| t.id == bg_id)
                        {
                            let short = name.rsplit('/').next().unwrap_or(name);
                            changed |= self.start_background_task(
                                bg_id,
                                "Agent".to_owned(),
                                short.to_owned(),
                                String::new(),
                                None,
                            );
                        }
                    }
                }
                changed
            }
            Some(CodexCall::WaitAgent) => {
                self.record_result(id, |detail| detail.set_output(&output));
                let mut changed = self.end_tool(id, failed);
                if !failed
                    && let Some(json) = Json::parse(codex_output_body(&output))
                    && let Some(Json::Object(statuses)) = json.get("status")
                {
                    for (agent_id, st_val) in statuses {
                        if let Some((state, res)) = codex_subagent_status(st_val) {
                            let bg_id = format!("codex-agent:{agent_id}");
                            changed |= self.finish_background_task(
                                &bg_id, "Agent", state, None, None, None, &res,
                            );
                        }
                    }
                }
                changed
            }
            Some(CodexCall::CloseAgent { target }) => {
                self.record_result(id, |detail| detail.set_output(&output));
                let mut changed = self.end_tool(id, failed);
                if !failed {
                    let bg_id = format!("codex-agent:{target}");
                    if self
                        .background_tasks
                        .iter()
                        .any(|t| t.id == bg_id && t.state == BackgroundTaskState::Running)
                    {
                        changed |= self.finish_background_task(
                            &bg_id,
                            "Agent",
                            BackgroundTaskState::Canceled,
                            None,
                            None,
                            None,
                            &output,
                        );
                    }
                }
                changed
            }
            None => {
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, failed)
            }
        }
    }

    /// 中断之后，没有结果的调用不会再有结果；但 Codex 子 agent 在独立线程运行，仍会回传通知。
    fn drop_running(&mut self) {
        self.codex_calls.clear();
        let mut dropped = Vec::new();
        self.running.retain(|id, at| {
            if id.starts_with("codex-agent:") {
                true
            } else {
                dropped.push((id.clone(), *at));
                false
            }
        });
        for (id, at) in dropped {
            self.settle_tool(at, true);
            if let Some(task) = self.background_tasks.iter_mut().find(|t| t.id == id)
                && task.state == BackgroundTaskState::Running
            {
                task.state = BackgroundTaskState::Canceled;
            }
        }
        for at in std::mem::take(&mut self.waiting) {
            self.settle_tool(at, true);
        }
    }

    // ---- pi、omp ----

    /// pi 和 omp 的会话文件：每行一条消息或事件。
    pub(super) fn read_pi(&mut self, entry: &Json) -> bool {
        match text(entry, "type") {
            "model_change" => {
                let model = text(entry, "modelId");
                return !model.is_empty() && set_opt(&mut self.meta.model, model);
            }
            "thinking_level_change" => {
                let level = text(entry, "thinkingLevel");
                return !level.is_empty() && set_opt(&mut self.meta.effort, level);
            }
            "compaction" => {
                let _ = self.meta.context_tokens.take();
                return self.push(ChatItem::Compacted);
            }
            "message" => {}
            _ => return false,
        }
        let Some(message) = entry.get("message") else {
            return false;
        };
        let content = message.get("content");
        match text(message, "role") {
            "user" => self.push_user(&content_text(content)),
            "assistant" => {
                let mut changed = false;
                let model = text(message, "model");
                if !model.is_empty() {
                    changed |= set_opt(&mut self.meta.model, model);
                }
                if let Some(usage) = message.get("usage") {
                    let num = |k: &str| {
                        usage
                            .get(k)
                            .and_then(Json::as_number)
                            .filter(|&v| v > 0.0)
                            .map_or(0, |v| v as u64)
                    };
                    let sum = num("input") + num("cacheRead") + num("cacheWrite");
                    let total = if sum > 0 { sum } else { num("totalTokens") };
                    if total > 0 {
                        changed |= set_u64(&mut self.meta.context_tokens, total);
                    }
                }
                if let Some(Json::String(text)) = content {
                    changed |= self.push_reply(text);
                }
                for block in content.and_then(Json::as_array).unwrap_or_default() {
                    changed |= match text(block, "type") {
                        "thinking" => self.push_thinking(text(block, "thinking")),
                        "text" => self.push_reply(text(block, "text")),
                        "toolCall" => {
                            let args = arguments(block.get("arguments"));
                            self.tasks
                                .tool(text(block, "name"), text(block, "id"), &args);
                            let (name, detail) = tool(text(block, "name"), &args);
                            let started = self.start_tool(text(block, "id"), &name, detail);
                            self.describe_call(ToolDetail::of_call(&name, &args));
                            started
                        }
                        _ => false,
                    };
                }
                changed
                    | match text(message, "stopReason") {
                        "aborted" => {
                            self.drop_running();
                            self.push(ChatItem::Interrupted)
                        }
                        "error" => {
                            let error = one_line(text(message, "errorMessage"));
                            !error.is_empty() && self.push(ChatItem::Error(error))
                        }
                        _ => false,
                    }
            }
            "toolResult" => {
                let failed = message.get("isError").and_then(Json::as_bool) == Some(true);
                let id = text(message, "toolCallId");
                let output = content_text(content);
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, failed)
            }
            // 用户用 `!` 运行的命令。
            "bashExecution" => {
                let code = message.get("exitCode").and_then(Json::as_number);
                let cancelled = message.get("cancelled").and_then(Json::as_bool) == Some(true);
                let failed = cancelled || code.is_some_and(|code| code != 0.0);
                let mut described = ToolDetail::default();
                described.set_command(text(message, "command"));
                described.set_output(text(message, "output"));
                described.exit_code = code.map(|code| code as i64);
                let changed = self.push(ChatItem::Tool {
                    name: "Bash".into(),
                    detail: one_line(text(message, "command")),
                    state: if failed {
                        ToolState::Failed
                    } else {
                        ToolState::Done
                    },
                });
                self.describe_call(described);
                changed
            }
            "compactionSummary" => {
                let _ = self.meta.context_tokens.take();
                self.push(ChatItem::Compacted)
            }
            _ => false,
        }
    }

    // ---- Grok Build ----

    /// Grok Build 的 `chat_history.jsonl`：`OpenAI` 的对话格式。
    pub(super) fn read_grok(&mut self, entry: &Json) -> bool {
        match text(entry, "type") {
            "user" => {
                if !matches!(entry.get("synthetic_reason"), None | Some(Json::Null)) {
                    return false;
                }
                let raw = content_text(entry.get("content"));
                if let Some(query) = tag(&raw, "user_query") {
                    let query = query.trim();
                    return !query.is_empty() && self.push(ChatItem::User(query.to_owned()));
                }
                // 其余带标签的是 Grok 自己加的说明。
                !raw.trim_start().starts_with("<user_info>") && self.push_user(&raw)
            }
            "assistant" => {
                let mut changed = false;
                let model = text(entry, "model");
                if !model.is_empty() {
                    changed |= set_opt(&mut self.meta.model, model);
                }
                if let Some(usage) = entry.get("usage") {
                    let tokens = usage
                        .get("prompt_tokens")
                        .or_else(|| usage.get("input_tokens"))
                        .and_then(Json::as_number)
                        .filter(|&v| v > 0.0)
                        .map(|v| v as u64);
                    if let Some(tokens) = tokens {
                        changed |= set_u64(&mut self.meta.context_tokens, tokens);
                    }
                }
                changed |= self.push_reply(&content_text(entry.get("content")));
                let calls = entry.get("tool_calls").and_then(Json::as_array);
                for call in calls.unwrap_or_default() {
                    let inner = call.get("function").unwrap_or(call);
                    let name = [text(call, "name"), text(inner, "name")];
                    let name = name.into_iter().find(|n| !n.is_empty()).unwrap_or("?");
                    let raw = call.get("arguments").or_else(|| inner.get("arguments"));
                    let args = arguments(raw);
                    let (name, detail) = tool(name, &args);
                    changed |= self.start_tool(text(call, "id"), &name, detail);
                    self.describe_call(ToolDetail::of_call(&name, &args));
                }
                changed
            }
            "tool_result" | "tool" => {
                let failed = entry.get("is_error").and_then(Json::as_bool) == Some(true);
                let id = text(entry, "tool_call_id");
                let output = content_text(entry.get("content"));
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, failed)
            }
            _ => false,
        }
    }

    // ---- Antigravity ----

    /// Antigravity 的一步。
    pub(super) fn read_step(&mut self, step: Option<Step>) -> bool {
        let Some(step) = step else {
            return false;
        };
        // 回退之后编号从较早的一步重新开始，后面的都作废。
        if let Some(at) = self
            .steps
            .iter()
            .position(|&(index, _)| index >= step.index)
        {
            let len = self.steps[at].1;
            self.steps.truncate(at);
            self.items.truncate(len);
            self.metas.truncate(len);
            self.waiting.clear();
            self.prune_background_after(len);
        }
        self.steps.push((step.index, self.items.len()));
        match step.kind {
            StepKind::User(text) => !text.is_empty() && self.push(ChatItem::User(text)),
            StepKind::Reply {
                text,
                thinking,
                calls,
                model,
                tokens,
            } => {
                self.waiting.clear();
                let mut changed = false;
                if let Some(model) = model {
                    changed |= set_opt(&mut self.meta.model, &model);
                    if let Some(effort) = effort_from_model(&model) {
                        changed |= set_opt(&mut self.meta.effort, effort);
                    }
                }
                if let Some(tokens) = tokens {
                    changed |= set_u64(&mut self.meta.context_tokens, tokens);
                }
                changed |= self.push_thinking(&thinking);
                changed |= self.push_reply(&text);
                for call in calls {
                    if let Some(args) = &call.task_args {
                        self.tasks.tool(&call.raw_name, "", args);
                    }
                    self.waiting.push_back(self.items.len());
                    changed |= self.start_tool("", &call.name, call.detail);
                    if !call.command.is_empty() {
                        let mut described = ToolDetail::default();
                        described.set_command(&call.command);
                        self.describe_call(described);
                    }
                }
                changed
            }
            StepKind::Result {
                failed,
                running,
                background,
                output,
                exit_code,
            } => {
                if let Some((bg_id, desc)) = background {
                    let at = self.waiting.pop_front();
                    let (kind, title) = at
                        .and_then(|i| self.items.get(i))
                        .and_then(|item| match item.as_ref() {
                            ChatItem::Tool { name, detail, .. } => {
                                Some((name.clone(), detail.clone()))
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| ("Bash".to_owned(), desc.clone()));
                    if let Some(at) = at {
                        self.running.insert(bg_id.clone(), at);
                        if !desc.is_empty() {
                            self.record_result_at(at, |detail| {
                                if detail.command.is_empty() {
                                    detail.set_command(&desc);
                                }
                            });
                        }
                    }
                    let title = if title.is_empty() { desc.clone() } else { title };
                    self.start_background_task(bg_id, kind, title, desc, at)
                } else if running {
                    false
                } else if let Some(at) = self.waiting.pop_front() {
                    if !output.is_empty() || exit_code.is_some() {
                        self.record_result_at(at, |detail| {
                            if !output.is_empty() {
                                detail.set_output(&output);
                            }
                            if exit_code.is_some() {
                                detail.exit_code = exit_code;
                            }
                        });
                    }
                    self.settle_tool(at, failed)
                } else {
                    false
                }
            }
            StepKind::TaskDone {
                id,
                state,
                duration,
                exit_code,
                output,
            } => self.finish_background_task(&id, "Bash", state, None, duration, exit_code, &output),
            StepKind::Error(text) => !text.is_empty() && self.push(ChatItem::Error(text)),
            StepKind::Compacted => {
                let _ = self.meta.context_tokens.take();
                self.push(ChatItem::Compacted)
            }
            StepKind::Other => true,
        }
    }

    /// 对话在别处开始、后来才在终端里继续时，文件里只有后面的步骤，前面的从数据库补上。
    /// `bytes` 是文件的开头。
    pub(super) fn read_history(&mut self, bytes: &[u8]) {
        let first = (bytes.split(|&b| b == b'\n').next())
            .and_then(|line| Json::parse(std::str::from_utf8(line).ok()?))
            .and_then(|json| Some(json.get("step_index")?.as_number()? as i64));
        let Some(first) = first.filter(|&first| first > 0) else {
            return;
        };
        for step in database::antigravity_before(&self.session, first) {
            self.read_step(Some(step));
        }
    }

    /// 处理从数据库读出的一项。
    pub(super) fn read_stored(&mut self, entry: database::Entry) {
        match entry {
            database::Entry::Message { id, timestamp_ms } => {
                self.current_line = super::LineCtx {
                    id: Some(id),
                    timestamp_ms,
                    ..Default::default()
                };
            }
            database::Entry::Step(step) => {
                self.read_step(Some(step));
            }
            database::Entry::Item(item) => {
                self.push(item);
            }
            database::Entry::Detail(detail) => self.describe_call(detail),
            database::Entry::Meta { model, tokens } => {
                if let Some(model) = model {
                    set_opt(&mut self.meta.model, &model);
                }
                if let Some(tokens) = tokens {
                    set_u64(&mut self.meta.context_tokens, tokens);
                }
            }
        }
    }
}

fn effort_from_model(model: &str) -> Option<&'static str> {
    let lower = model.to_ascii_lowercase();
    if lower.ends_with("-xhigh") {
        Some("xhigh")
    } else if lower.ends_with("-high") {
        Some("high")
    } else if lower.ends_with("-medium") {
        Some("medium")
    } else if lower.ends_with("-low") {
        Some("low")
    } else {
        None
    }
}

/// Antigravity 一次工具调用的解析结果。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct StepCall {
    pub(super) raw_name: String,
    pub(super) name: String,
    pub(super) detail: String,
    pub(super) command: String,
    pub(super) task_args: Option<Json>,
}

/// Antigravity 对话中的一步。
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Step {
    pub(super) index: i64,
    pub(super) kind: StepKind,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum StepKind {
    User(String),
    Reply {
        text: String,
        thinking: String,
        calls: Vec<StepCall>,
        model: Option<String>,
        tokens: Option<u64>,
    },
    Result {
        failed: bool,
        running: bool,
        background: Option<(String, String)>,
        output: String,
        exit_code: Option<i64>,
    },
    TaskDone {
        id: String,
        state: BackgroundTaskState,
        duration: Option<String>,
        exit_code: Option<i64>,
        output: String,
    },
    Error(String),
    Compacted,
    Other,
}

fn parse_agy_background_start(content: &str) -> Option<(String, String)> {
    const MARKER: &str = "Tool is running as a background task with task id:";
    let id = content.lines().find_map(|line| {
        let rest = line.split_once(MARKER)?.1.trim();
        let tok = rest.split_whitespace().next()?.trim_matches('"');
        (!tok.is_empty()).then(|| tok.to_owned())
    })?;
    let desc = content
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("Task Description:")
                .map(|s| s.trim().to_owned())
        })
        .unwrap_or_default();
    Some((id, desc))
}

fn parse_exit_code(content: &str) -> Option<i64> {
    let rest = content.split_once("Command exited with code ")?.1;
    let digits: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

fn parse_command_output(content: &str) -> String {
    let Some((_, rest)) = content.split_once("Command output:\n") else {
        return String::new();
    };
    let end = ["\nLog: ", "\n</SYSTEM_MESSAGE>"]
        .into_iter()
        .filter_map(|pat| rest.find(pat))
        .min()
        .unwrap_or(rest.len());
    rest[..end].trim_end().to_owned()
}

fn parse_agy_task_message(content: &str) -> Option<StepKind> {
    const PREFIX: &str = "Task id \"";
    let (_, after_prefix) = content.split_once(PREFIX)?;
    let (id, rest) = after_prefix.split_once('"')?;
    if id.is_empty() {
        return None;
    }
    let rest = rest.trim_start();
    let (state, body) = if let Some(b) = rest.strip_prefix("finished with result:") {
        let exit_code = parse_exit_code(b);
        let st = if exit_code.is_some_and(|c| c != 0) {
            BackgroundTaskState::Failed
        } else {
            BackgroundTaskState::Done
        };
        (st, b)
    } else {
        let b = rest
            .strip_prefix("was canceled with result:")
            .or_else(|| rest.strip_prefix("was cancelled with result:"))?;
        (BackgroundTaskState::Canceled, b)
    };
    let duration = body.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Duration:")
            .map(|d| d.trim().to_owned())
            .filter(|d| !d.is_empty())
    });
    let exit_code = parse_exit_code(body);
    let output = parse_command_output(body);
    Some(StepKind::TaskDone {
        id: id.to_owned(),
        state,
        duration,
        exit_code,
        output,
    })
}

impl Step {
    /// 解析 `transcript.jsonl` 的一行。
    pub(super) fn parse(entry: &Json) -> Option<Self> {
        let index = entry.get("step_index")?.as_number()? as i64;
        let kind = match text(entry, "type") {
            "USER_INPUT" => {
                let raw = text(entry, "content");
                let said = step_user(raw);
                StepKind::User(if said.is_empty() {
                    uploaded_media_label(raw)
                } else {
                    said
                })
            }
            "PLANNER_RESPONSE" => {
                let calls = entry.get("tool_calls").and_then(Json::as_array);
                let model = entry
                    .get("model")
                    .and_then(Json::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned);
                let num = |k: &str| {
                    entry
                        .get(k)
                        .and_then(Json::as_number)
                        .filter(|&v| v > 0.0)
                        .map_or(0, |v| v as u64)
                };
                let sum = num("input_tokens") + num("cache_read_tokens");
                StepKind::Reply {
                    text: text(entry, "content").to_owned(),
                    thinking: text(entry, "thinking").to_owned(),
                    calls: (calls.unwrap_or_default().iter())
                        .map(|c| step_tool(text(c, "name"), c.get("args").unwrap_or(&Json::Null)))
                        .collect(),
                    model,
                    tokens: (sum > 0).then_some(sum),
                }
            }
            "GENERIC" => {
                let status = text(entry, "status");
                let content = text(entry, "content");
                let background = parse_agy_background_start(content);
                let exit_code = if background.is_some() {
                    None
                } else {
                    parse_exit_code(content)
                };
                let output = if background.is_some() {
                    String::new()
                } else {
                    parse_command_output(content)
                };
                let failed = status == "ERROR" || exit_code.is_some_and(|c| c != 0);
                let running = status == "RUNNING" && background.is_none();
                StepKind::Result {
                    failed,
                    running,
                    background,
                    output,
                    exit_code,
                }
            }
            "SYSTEM_MESSAGE" => {
                parse_agy_task_message(text(entry, "content")).unwrap_or(StepKind::Other)
            }
            "ERROR_MESSAGE" => StepKind::Error(one_line(text(entry, "error"))),
            "CHECKPOINT" => StepKind::Compacted,
            _ => StepKind::Other,
        };
        Some(Self { index, kind })
    }
}

/// 当用户只上传图片没有文字时，从附加说明里提取图片文件名。
fn uploaded_media_label(raw: &str) -> String {
    let names: Vec<String> = raw
        .lines()
        .filter_map(|line| {
            let path = line.trim().strip_prefix("- ")?;
            if !path.contains(".user_uploaded") {
                return None;
            }
            let base = path.rsplit('/').next()?;
            (!base.is_empty()).then(|| format!("[{base}]"))
        })
        .collect();
    names.join(" ")
}

/// 用户输入的文字，不含 Antigravity 附加的说明。
pub(super) fn step_user(raw: &str) -> String {
    if let Some(said) = tag(raw, "USER_REQUEST") {
        return said.trim().to_owned();
    }
    let mut out = without_reminders(raw);
    for name in ["ADDITIONAL_METADATA", "USER_SETTINGS_CHANGE"] {
        let (open, close) = (format!("<{name}>"), format!("</{name}>"));
        while let Some(start) = out.find(&open) {
            let end =
                (out[start..].find(&close)).map_or(out.len(), |len| start + len + close.len());
            out.replace_range(start..end, "");
        }
    }
    out.replace("<USER_REQUEST>", "").trim().to_owned()
}

/// Antigravity 的工具名 → Claude Code 的工具名，和这一步的说明。每个参数的值都是写成文字的 JSON。
pub(super) fn step_tool(name: &str, args: &Json) -> StepCall {
    let arg = |keys: &[&str]| {
        let found = keys.iter().find_map(|key| {
            let raw = args.get(key)?.as_str()?;
            let value = match Json::parse(raw) {
                Some(Json::String(value)) => value,
                Some(_) => return None,
                // 太长被截断时不是完整的 JSON。
                None => raw.trim_matches('"').to_owned(),
            };
            (!value.trim().is_empty()).then(|| one_line(&value))
        });
        found.unwrap_or_default()
    };
    const FILE: &[&str] = &["Path", "AbsolutePath", "TargetFile", "path"];
    let mut command = String::new();
    let task_args = (name == "update_steps").then(|| args.clone());
    let (mapped, detail) = match name {
        "run_command" => {
            command = arg(&["CommandLine", "command"]);
            ("Bash", arg(&["toolSummary", "CommandLine", "command"]))
        }
        "view_file" | "read_file" => ("Read", arg(FILE)),
        "write_to_file" | "write_file" => ("Write", arg(FILE)),
        "replace_file_content" | "edit_file" | "multi_replace_file_content" => ("Edit", arg(FILE)),
        "grep_search" => ("Grep", arg(&["Query", "query"])),
        "find_by_name" => ("Glob", arg(&["Pattern"])),
        "list_dir" => ("LS", arg(&["DirectoryPath", "Path"])),
        "search_web" => ("WebSearch", arg(&["query", "Query"])),
        "read_url_content" => ("WebFetch", arg(&["Url", "url"])),
        "invoke_subagent" => ("Agent", arg(&["Role", "Prompt"])),
        "manage_task" => ("Bash", arg(&["Action", "TaskId"])),
        "call_mcp_tool" => {
            return StepCall {
                raw_name: name.to_owned(),
                name: arg(&["ToolName"]),
                detail: arg(&["toolAction"]),
                command,
                task_args: None,
            };
        }
        other => (other, arg(&["toolAction", "toolSummary"])),
    };
    StepCall {
        raw_name: name.to_owned(),
        name: mapped.to_owned(),
        detail,
        command,
        task_args,
    }
}

#[cfg(test)]
#[path = "formats_tests.rs"]
mod tests;
