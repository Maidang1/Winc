//! Claude Code 以外各种 agent 的对话格式。
//!
//! 工具名和参数换成 Claude Code 里对应的说法，界面只需要认识一套。

use winc_config::Json;

use super::{
    ChatItem, ToolDetail, ToolState, Transcript, database, one_line, set_opt, set_u64, tag,
    without_reminders,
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
                    "user" if !codex_context(&said) => {
                        let said = said.trim();
                        !said.is_empty() && self.push(ChatItem::User(said.to_owned()))
                    }
                    "assistant" => self.push_reply(&without_citations(&said)),
                    _ => false,
                }
            }
            // `wait` 只是等待还在运行的命令。
            ("response_item", "function_call") if text(item, "name") != "wait" => {
                let args = arguments(item.get("arguments"));
                self.tasks.tool(text(item, "name"), id, &args);
                let (name, detail) = tool(text(item, "name"), &args);
                let changed = self.start_tool(id, &name, detail);
                self.describe_call(ToolDetail::of_call(&name, &args));
                changed
            }
            ("response_item", "custom_tool_call") => {
                let (name, detail) = match text(item, "name") {
                    "exec" => codex_script(text(item, "input")),
                    name => tool(name, item),
                };
                let changed = self.start_tool(id, &name, detail);
                self.describe_call(match text(item, "name") {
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
                let output = content_text(item.get("output"));
                self.record_result(id, |detail| detail.set_output(&output));
                self.end_tool(id, codex_failed(item.get("output")))
            }
            _ => false,
        }
    }

    /// 中断之后，没有结果的调用不会再有结果。
    fn drop_running(&mut self) {
        let left: Vec<usize> = self.running.drain().map(|(_, at)| at).collect();
        for at in left.into_iter().chain(std::mem::take(&mut self.waiting)) {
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
                for (name, detail) in calls {
                    self.waiting.push_back(self.items.len());
                    changed |= self.start_tool("", &name, detail);
                }
                changed
            }
            StepKind::Result { failed } => {
                (self.waiting.pop_front()).is_some_and(|at| self.settle_tool(at, failed))
            }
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

/// Antigravity 对话中的一步。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Step {
    pub(super) index: i64,
    pub(super) kind: StepKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum StepKind {
    User(String),
    Reply {
        text: String,
        thinking: String,
        calls: Vec<(String, String)>,
        model: Option<String>,
        tokens: Option<u64>,
    },
    Result {
        failed: bool,
    },
    Error(String),
    Compacted,
    Other,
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
            "GENERIC" => StepKind::Result {
                failed: text(entry, "status") == "ERROR",
            },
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
pub(super) fn step_tool(name: &str, args: &Json) -> (String, String) {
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
    let (name, detail) = match name {
        "run_command" => ("Bash", arg(&["toolSummary", "CommandLine", "command"])),
        "view_file" | "read_file" => ("Read", arg(FILE)),
        "write_to_file" | "write_file" => ("Write", arg(FILE)),
        "replace_file_content" | "edit_file" | "multi_replace_file_content" => ("Edit", arg(FILE)),
        "grep_search" => ("Grep", arg(&["Query", "query"])),
        "find_by_name" => ("Glob", arg(&["Pattern"])),
        "list_dir" => ("LS", arg(&["DirectoryPath", "Path"])),
        "search_web" => ("WebSearch", arg(&["query", "Query"])),
        "read_url_content" => ("WebFetch", arg(&["Url", "url"])),
        "call_mcp_tool" => return (arg(&["ToolName"]), arg(&["toolAction"])),
        other => (other, arg(&["toolAction", "toolSummary"])),
    };
    (name.to_owned(), detail)
}

#[cfg(test)]
#[path = "formats_tests.rs"]
mod tests;
