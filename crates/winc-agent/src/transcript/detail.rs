//! 工具调用的明细：完整命令、输出、改动的行。只供展开查看，长内容截短后保存。

use winc_config::Json;

/// 命令和改动内容最多保留的字节数。
const INPUT_BYTES: usize = 8 << 10;
/// 输出只保留末尾这么多字节：错误和结论通常在最后。
const OUTPUT_BYTES: usize = 8 << 10;

/// 一个文件的改动。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileChange {
    /// 工具参数里写的路径，可能是相对路径。
    pub path: String,
    /// 增加的行数。
    pub added: usize,
    /// 删除的行数。
    pub removed: usize,
}

/// 一次工具调用的明细。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolDetail {
    /// 运行的完整命令，可能有多行；不是命令时为空。
    pub command: String,
    /// 输出的文字，去掉了 agent 自己加的说明。
    pub output: String,
    /// 命令的退出码。
    pub exit_code: Option<i64>,
    /// 改动的文件。
    pub files: Vec<FileChange>,
    /// 改动的内容，每行以 `+`、`-` 或空格开头。
    pub diff: String,
}

fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or_default()
}

/// `keys` 中第一个不为空的文字。
fn any<'a>(json: &'a Json, keys: &[&str]) -> &'a str {
    (keys.iter().map(|key| text(json, key)))
        .find(|v| !v.is_empty())
        .unwrap_or_default()
}

/// 不超过 `limit` 字节的开头，不切断字符。
fn head(text: &str, limit: usize) -> &str {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// 不超过 `limit` 字节的末尾，从完整的一行开始。
fn tail(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut start = text.len() - limit;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let rest = &text[start..];
    rest.find('\n').map_or(rest, |at| &rest[at + 1..])
}

/// 去掉终端的颜色等控制序列，`\r` 覆盖的进度只留最后一次。
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek() != Some(&'\n') => {
                let line = out.rfind('\n').map_or(0, |at| at + 1);
                out.truncate(line);
            }
            '\r' => {}
            '\t' => out.push_str("    "),
            c if c.is_control() && c != '\n' => {}
            c => out.push(c),
        }
    }
    out
}

impl ToolDetail {
    /// 工具 `name`（已换成 Claude Code 的说法）的参数 `args` 里的明细。
    pub(super) fn of_call(name: &str, args: &Json) -> Self {
        let mut detail = Self::default();
        match name {
            "Bash" | "PowerShell" => {
                let command = match args.get("command").and_then(Json::as_array) {
                    Some(argv) => argv_line(argv),
                    None => any(args, &["command", "cmd"]).to_owned(),
                };
                detail.set_command(&command);
            }
            "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
                let patch = any(args, &["input", "patch", "patchText"]);
                if patch.contains("*** ") {
                    detail.read_patch(patch);
                    return detail;
                }
                let path = any(
                    args,
                    &[
                        "file_path",
                        "filePath",
                        "path",
                        "target_file",
                        "notebook_path",
                    ],
                );
                if path.is_empty() {
                    return detail;
                }
                detail.files.push(FileChange {
                    path: path.to_owned(),
                    ..FileChange::default()
                });
                let edits = args.get("edits").and_then(Json::as_array);
                for edit in edits.unwrap_or(std::slice::from_ref(args)) {
                    detail.replace(
                        any(edit, &["old_string", "oldString", "oldText", "old_str"]),
                        any(edit, &["new_string", "newString", "newText", "new_str"]),
                    );
                }
            }
            _ => {}
        }
        detail
    }

    pub(super) fn set_command(&mut self, command: &str) {
        head(command.trim(), INPUT_BYTES).clone_into(&mut self.command);
    }

    /// 一段文字换成另一段，开头和末尾相同的行不算改动。
    fn replace(&mut self, old: &str, new: &str) {
        let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
        let same = (old.iter().zip(&new)).take_while(|(a, b)| a == b).count();
        let (old, new) = (&old[same..], &new[same..]);
        let same = (old.iter().rev().zip(new.iter().rev()))
            .take_while(|(a, b)| a == b)
            .count();
        for line in &old[..old.len() - same] {
            self.line('-', line);
        }
        for line in &new[..new.len() - same] {
            self.line('+', line);
        }
    }

    /// 记下最后一个文件的一行改动。
    fn line(&mut self, mark: char, line: &str) {
        if let Some(file) = self.files.last_mut() {
            match mark {
                '+' => file.added += 1,
                '-' => file.removed += 1,
                _ => {}
            }
        }
        if self.diff.len() < INPUT_BYTES {
            self.diff.push(mark);
            self.diff.push_str(&plain(head(line, 400)));
            self.diff.push('\n');
        }
    }

    /// `apply_patch` 的补丁。
    pub(super) fn read_patch(&mut self, patch: &str) {
        for line in patch.lines() {
            if let Some(rest) = line.strip_prefix("*** ") {
                if let Some((kind, path)) = rest.split_once(" File: ")
                    && matches!(kind, "Update" | "Add" | "Delete")
                {
                    self.files.push(FileChange {
                        path: path.trim().to_owned(),
                        ..FileChange::default()
                    });
                }
                continue;
            }
            if let Some(mark @ ('+' | '-' | ' ')) = line.chars().next() {
                self.line(mark, &line[1..]);
            }
        }
    }

    /// Claude Code 在结果里附的实际改动，比参数准确。
    pub(super) fn read_claude_result(&mut self, result: &Json) {
        let hunks = (result.get("structuredPatch"))
            .and_then(Json::as_array)
            .unwrap_or_default();
        let created = text(result, "type") == "create";
        if self.files.len() != 1 || hunks.is_empty() && !created {
            return;
        }
        self.diff.clear();
        let file = &mut self.files[0];
        (file.added, file.removed) = (0, 0);
        if hunks.is_empty() {
            for line in text(result, "content").lines() {
                self.line('+', line);
            }
        }
        for line in (hunks.iter())
            .filter_map(|hunk| hunk.get("lines")?.as_array())
            .flatten()
            .filter_map(Json::as_str)
        {
            if let Some(mark @ ('+' | '-' | ' ')) = line.chars().next() {
                self.line(mark, &line[1..]);
            }
        }
    }

    /// 记下输出；Codex 在前面加的说明换成退出码。
    pub(super) fn set_output(&mut self, raw: &str) {
        let mut body = raw.to_owned();
        if raw.starts_with('{')
            && let Some(json) = Json::parse(raw)
            && let Some(meta) = json.get("metadata")
        {
            let code = meta.get("exit_code").and_then(Json::as_number);
            self.exit_code = code.map(|code| code as i64);
            text(&json, "output").clone_into(&mut body);
        } else if let Some((intro, rest)) = raw.split_once("Output:\n")
            && intro.lines().count() <= 6
        {
            let code = intro.lines().find_map(|line| {
                let code = (line.strip_prefix("Exit code: "))
                    .or_else(|| line.strip_prefix("Process exited with code "))?;
                code.trim().parse().ok()
            });
            if code.is_some() || intro.starts_with("Chunk ID") {
                self.exit_code = code;
                rest.clone_into(&mut body);
            }
        } else if let Some(rest) = raw.strip_prefix("Exit code ") {
            // Claude Code 的命令失败时第一行是退出码。
            let (code, rest) = rest.split_once('\n').unwrap_or((rest, ""));
            if let Ok(code) = code.trim().parse() {
                self.exit_code = Some(code);
                rest.clone_into(&mut body);
            }
        }
        // 先截短再清理，超长的输出不必整段处理。
        let body = plain(tail(&body, OUTPUT_BYTES));
        body.trim_matches('\n')
            .trim_end()
            .clone_into(&mut self.output);
    }
}

/// 命令的参数列表；`["bash", "-lc", "命令"]` 只取命令。
fn argv_line(argv: &[Json]) -> String {
    let argv: Vec<&str> = argv.iter().filter_map(Json::as_str).collect();
    match argv.as_slice() {
        [shell, flag, rest @ ..]
            if !rest.is_empty() && shell.ends_with("sh") && flag.starts_with('-') =>
        {
            rest.join(" ")
        }
        all => all.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    #[test]
    fn edits_count_only_changed_lines() {
        let args =
            json(r#"{"file_path":"/r/a.rs","old_string":"a\nb\nc","new_string":"a\nx\ny\nc"}"#);
        let detail = ToolDetail::of_call("Edit", &args);
        assert_eq!(detail.diff, "-b\n+x\n+y\n");
        assert_eq!((detail.files[0].added, detail.files[0].removed), (2, 1));
    }

    #[test]
    fn patches_keep_each_file_apart() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@\n x\n-old\n+new\n+more\n*** Add File: 新.md\n+你好\n*** End Patch";
        let mut detail = ToolDetail::default();
        detail.read_patch(patch);
        let counts: Vec<_> = (detail.files.iter())
            .map(|f| (f.path.as_str(), f.added, f.removed))
            .collect();
        assert_eq!(counts, [("a.rs", 2, 1), ("新.md", 1, 0)]);
    }

    #[test]
    fn claude_results_replace_the_guess() {
        let args = json(r#"{"file_path":"/r/a.rs","content":"a\nb\n"}"#);
        let mut detail = ToolDetail::of_call("Write", &args);
        assert_eq!(detail.files[0].added, 0);
        let patch = json(r#"{"type":"update","structuredPatch":[{"lines":[" a","-b","+c"]}]}"#);
        detail.read_claude_result(&patch);
        assert_eq!((detail.files[0].added, detail.files[0].removed), (1, 1));
        let created = json(r#"{"type":"create","content":"a\nb\n","structuredPatch":[]}"#);
        detail.read_claude_result(&created);
        assert_eq!((detail.files[0].added, detail.files[0].removed), (2, 0));
    }

    #[test]
    fn output_drops_preambles_and_control_sequences() {
        let read = |raw: &str| {
            let mut detail = ToolDetail::default();
            detail.set_output(raw);
            (detail.output, detail.exit_code)
        };
        let codex =
            "Chunk ID: 1\nProcess exited with code 101\nOutput:\n\u{1b}[31merror\u{1b}[0m\n";
        assert_eq!(read(codex), ("error".into(), Some(101)));
        let shell = r#"{"output":"ok\n","metadata":{"exit_code":0}}"#;
        assert_eq!(read(shell), ("ok".into(), Some(0)));
        assert_eq!(read("Exit code 2\n坏了"), ("坏了".into(), Some(2)));
        assert_eq!(read("10%\r50%\r100%\r\n好"), ("100%\n好".into(), None));
        // 正文里出现的 `Output:` 不当作说明。
        assert_eq!(read("Output:\nx"), ("Output:\nx".into(), None));
        let long = "你好\n".repeat(5000);
        let (output, _) = read(&long);
        assert!(output.len() <= OUTPUT_BYTES && output.starts_with("你好"));
    }
}
