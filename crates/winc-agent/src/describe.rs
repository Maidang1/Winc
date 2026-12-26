//! 终端的显示信息提取：种类、图标类别、名称、任务说明与用时。

use crate::Terminal;
use crate::transcript::ChatAgent;

/// 运行时包装器：前台程序是这些命令时，继续检查其 `argv` 以识别实际运行的 agent。
const WRAPPERS: &[&str] = &[
    "node", "nodejs", "bun", "deno", "python", "python3", "npx", "env",
];

/// 常见的 shell 程序名。
const SHELLS: &[&str] = &["sh", "zsh", "bash", "fish", "nu", "pwsh", "powershell", "cmd"];

/// 已知 agent 名称（用于过滤判断）。
const KNOWN_AGENTS: &[&str] = &[
    "claude",
    "claude-code",
    "codex",
    "antigravity",
    "agy",
    "opencode",
    "pi",
    "omp",
    "grok",
    "aider",
    "gemini",
    "goose",
    "amp",
];

/// 提取路径或命令名的基本文件名（同时处理 `/` 和 `\`）。
fn basename(raw: &str) -> &str {
    raw.rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches(".exe")
}

fn is_wrapper(name: &str) -> bool {
    let lower = basename(name).to_ascii_lowercase();
    WRAPPERS.contains(&lower.as_str())
}

fn is_shell(name: &str) -> bool {
    let lower = basename(name).to_ascii_lowercase();
    SHELLS.contains(&lower.as_str())
}

fn is_known_name(raw: &str) -> bool {
    let lower = basename(raw).to_ascii_lowercase();
    KNOWN_AGENTS.contains(&lower.as_str())
}

/// 从可选进程名和 `argv` 解析实际运行的程序名；若首项是 `node` 等运行时包装器，则跳过选项查找脚本名。
fn program_from_argv(name: Option<&str>, argv: &[String]) -> Option<String> {
    let head = name
        .filter(|s| !s.is_empty())
        .or_else(|| argv.first().map(String::as_str).filter(|s| !s.is_empty()))?;
    if !is_wrapper(head) {
        return Some(basename(head).to_owned());
    }
    // 跳过运行时自身与选项参数，找到真正执行的脚本或子程序。
    for arg in argv.iter().skip(1) {
        if arg == "--" {
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let base = basename(arg);
        if !base.is_empty() && !base.contains('=') {
            return Some(base.to_owned());
        }
    }
    Some(basename(head).to_owned())
}

/// 解析前台进程的实际程序名：若 `fg.name` 并非已知 agent（如 macOS 上 Claude Code
/// 的版本号进程名 `2.1.357`），但 `fg.argv` 指向已知 agent，则优先返回 `fg.argv` 的结果。
fn foreground_program(fg: &crate::Foreground) -> Option<String> {
    let from_name = program_from_argv(Some(&fg.name), &fg.argv);
    if from_name.as_deref().is_some_and(is_known_name) {
        return from_name;
    }
    let from_argv = program_from_argv(None, &fg.argv);
    if from_argv.as_deref().is_some_and(is_known_name) {
        return from_argv;
    }
    from_name
}

/// 判断终端当前或自报的程序是否为已知 agent。
#[must_use]
pub fn is_known_agent(term: &Terminal) -> bool {
    if term
        .status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .is_some_and(is_known_name)
    {
        return true;
    }
    if term
        .foreground
        .as_ref()
        .and_then(foreground_program)
        .as_deref()
        .is_some_and(is_known_name)
    {
        return true;
    }
    program_from_argv(None, &term.argv)
        .as_deref()
        .is_some_and(is_known_name)
}

/// 判断终端是否为 agent（排除普通 shell 与普通进程）。
///
/// 命中任一条件即视为 agent：
/// 1. 当前仍有活跃的状态上报（`status` 非空且 `status.app` 不是 shell）；
/// 2. 当前前台进程或启动命令属于已知 agent；
/// 3. 非 shell 直接启动（如自定义 agent 命令）且曾上报过状态（`reported`）。
#[must_use]
pub fn is_agent(term: &Terminal) -> bool {
    if let Some(status) = &term.status
        && !status.app.as_deref().is_some_and(is_shell)
    {
        return true;
    }
    if is_known_agent(term) {
        return true;
    }
    term.reported
        && program_from_argv(None, &term.argv)
            .as_deref()
            .is_some_and(|prog| !is_shell(prog))
}

/// 终端的种类：`status.app` → 前台程序名 → `argv[0]`。
#[must_use]
pub fn kind(term: &Terminal) -> String {
    if let Some(app) = term
        .status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .filter(|s| !s.is_empty())
    {
        return app.to_owned();
    }
    if let Some(fg) = &term.foreground
        && let Some(prog) = foreground_program(fg)
    {
        return prog;
    }
    if let Some(prog) = program_from_argv(None, &term.argv) {
        return prog;
    }
    "terminal".to_owned()
}

/// 终端里运行的 agent 能显示成对话时，返回它是哪一种。
#[must_use]
pub fn chat_agent(term: &Terminal) -> Option<ChatAgent> {
    ChatAgent::from_program(&basename(&kind(term)).to_ascii_lowercase())
}

/// 归一化到内置图标标识；没有内置图标时返回 `None`（界面显示通用终端图标）。
#[must_use]
pub fn icon_kind(term: &Terminal) -> Option<&'static str> {
    let lower = basename(&kind(term)).to_ascii_lowercase();
    match lower.as_str() {
        "claude" | "claude-code" => Some("claude"),
        "codex" => Some("codex"),
        "antigravity" | "agy" => Some("antigravity"),
        _ => None,
    }
}

/// 终端的显示名称：`name` → 种类加地址。
#[must_use]
pub fn name(term: &Terminal) -> String {
    if let Some(name) = term.name.as_deref().filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    format!("{} {}", kind(term), term.address)
}

/// 已知需要吃掉下一个参数的 `claude` / `codex` 命令行选项。
fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--model"
            | "-m"
            | "--profile"
            | "-p"
            | "--cwd"
            | "-C"
            | "--sandbox"
            | "-s"
            | "--approval-mode"
            | "-a"
            | "--permission-mode"
            | "--max-turns"
            | "--output-format"
            | "--input-format"
            | "--resume"
            | "-r"
            | "--add-dir"
            | "--config"
            | "-c"
            | "--provider"
            | "--thinking"
            | "--effort"
            | "--append-system-prompt"
            | "--system-prompt"
            | "--allowedTools"
            | "--disallowedTools"
            | "--settings"
    )
}

/// 跳过后会失去「首个位置参数即任务」语义的子命令。
fn is_subcommand(word: &str) -> bool {
    matches!(
        word,
        "mcp" | "config" | "login" | "logout" | "update" | "help" | "doctor" | "auth" | "resume"
    )
}

fn extract_task_from_argv(argv: &[String]) -> Option<String> {
    if argv.is_empty() {
        return None;
    }
    // 找到 claude / codex 命令的位置（跳过 node、env 等包装器）。
    let mut start = None;
    let mut agent = "";
    for (idx, arg) in argv.iter().enumerate() {
        let base = basename(arg).to_ascii_lowercase();
        if matches!(base.as_str(), "claude" | "claude-code" | "codex") {
            start = Some(idx + 1);
            agent = if base == "codex" { "codex" } else { "claude" };
            break;
        }
        if idx == 0 && !is_wrapper(&base) {
            return None;
        }
    }
    let mut i = start?;
    let mut saw_double_dash = false;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if !saw_double_dash {
            if arg == "--" {
                saw_double_dash = true;
                i += 1;
                continue;
            }
            if arg.starts_with('-') {
                // `--opt=val` 只占一个参数；独立的 `--opt` 且需要值时跳过下一项。
                if !arg.contains('=') && takes_value(arg) {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if agent == "codex" && arg == "exec" {
                i += 1;
                continue;
            }
            if is_subcommand(arg) {
                return None;
            }
        }
        let trimmed = arg.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    None
}

/// 去掉标题首尾空白和开头的转圈符号（如 `⠂ 修复换行`、`✳ 修复换行`）。
///
/// 程序运行时会不停更换这个符号，不去掉的话每换一次都算标题变化。符号后面没有空白时视为正文。
#[must_use]
pub fn strip_spinner(title: &str) -> &str {
    let title = title.trim();
    let mut chars = title.chars();
    let spins = chars.next().is_some_and(|c| {
        matches!(c, '\u{2800}'..='\u{28ff}' | '\u{25d0}'..='\u{25d3}' | '\u{25f4}'..='\u{25f7}')
            || matches!(c, '·' | '✢' | '✳' | '✶' | '✻' | '✽')
    });
    let rest = chars.as_str().trim_start_matches('\u{fe0f}');
    if spins && (rest.is_empty() || rest.starts_with(char::is_whitespace)) {
        rest.trim_start()
    } else {
        title
    }
}

/// 从启动参数中提取任务说明；目前仅对 `claude`、`codex` 识别，无法确定时返回 `None`。
#[must_use]
pub fn launch_task(term: &Terminal) -> Option<String> {
    if let Some(task) = extract_task_from_argv(&term.argv) {
        return Some(task);
    }
    // 当终端从 shell 启动时，再检查前台进程的 argv。
    let launched_shell = term
        .argv
        .first()
        .is_some_and(|head| is_shell(head));
    if launched_shell && let Some(fg) = &term.foreground {
        return extract_task_from_argv(&fg.argv);
    }
    None
}

/// 终端的干净任务标题：`launch_task` → 非空 `status.title` → 非空 `title` → 非空 `status.msg`。
///
/// 忽略与终端种类名或常见 shell 相同的无意义标题，且不退回原始命令行或路径；没有时返回 `None`，
/// 由界面在第一行显示名称、第二行显示状态词。
#[must_use]
pub fn job(term: &Terminal) -> Option<String> {
    let k = kind(term);
    let clean = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(&k) || is_shell(trimmed) {
            None
        } else {
            Some(trimmed.to_owned())
        }
    };
    if let Some(t) = launch_task(term).and_then(|s| clean(&s)) {
        return Some(t);
    }
    if let Some(t) = term
        .status
        .as_ref()
        .and_then(|s| s.title.as_deref())
        .and_then(clean)
    {
        return Some(t);
    }
    if let Some(t) = clean(strip_spinner(&term.title)) {
        return Some(t);
    }
    term.status
        .as_ref()
        .and_then(|s| s.msg.as_deref())
        .and_then(clean)
}

/// 终端的任务描述：启动参数中的任务 → `status.title` → `title` → `status.msg` → 命令行。
#[must_use]
pub fn task(term: &Terminal) -> String {
    if let Some(t) = launch_task(term) {
        return t;
    }
    if let Some(t) = term
        .status
        .as_ref()
        .and_then(|s| s.title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return t.to_owned();
    }
    let title = strip_spinner(&term.title);
    if !title.is_empty() {
        return title.to_owned();
    }
    if let Some(m) = term
        .status
        .as_ref()
        .and_then(|s| s.msg.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return m.to_owned();
    }
    if let Some(fg) = &term.foreground
        && !fg.argv.is_empty()
    {
        return fg.argv.join(" ");
    }
    let joined = term.argv.join(" ");
    if !joined.is_empty() {
        return joined;
    }
    term.cwd.to_string_lossy().into_owned()
}

/// 从最近状态变更（缺省时为创建时间）至今经过的毫秒数。
#[must_use]
pub fn elapsed_ms(term: &Terminal, now_ms: u64) -> u64 {
    let since = term.status_ms.unwrap_or(term.created_ms);
    now_ms.saturating_sub(since)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Foreground, Status};
    use std::path::PathBuf;

    fn base_term() -> Terminal {
        Terminal {
            address: "t7".into(),
            parent: None,
            name: None,
            argv: vec!["/bin/zsh".into(), "-l".into()],
            cwd: PathBuf::from("/repo"),
            foreground: None,
            title: String::new(),
            reported: false,
            status: None,
            status_ms: None,
            created_ms: 1_000,
            live: true,
            exit_code: None,
            turn: 0,
        }
    }

    #[test]
    fn strips_only_a_leading_spinner_from_titles() {
        assert_eq!(strip_spinner("⠂ fix wrap"), "fix wrap");
        assert_eq!(strip_spinner(" ✳ fix wrap "), "fix wrap");
        assert_eq!(strip_spinner("✳\u{fe0f} fix wrap"), "fix wrap");
        assert_eq!(strip_spinner("⠐"), "");
        assert_eq!(strip_spinner("fix ✳ wrap"), "fix ✳ wrap");
        assert_eq!(strip_spinner("·dot"), "·dot");
        assert_eq!(strip_spinner("- list"), "- list");
    }

    #[test]
    fn resolves_wrapper_node_to_claude_and_extracts_task() {
        let mut t = base_term();
        t.foreground = Some(Foreground {
            name: "node".into(),
            argv: vec![
                "node".into(),
                "/usr/local/bin/claude".into(),
                "--model".into(),
                "opus".into(),
                "fix wrap bug".into(),
            ],
            cwd: PathBuf::from("/repo"),
            pid: None,
        });
        assert!(is_known_agent(&t));
        assert_eq!(kind(&t), "claude");
        assert_eq!(icon_kind(&t), Some("claude"));
        assert_eq!(name(&t), "claude t7");
        assert_eq!(task(&t), "fix wrap bug");
    }

    #[test]
    fn task_fallback_order_matches_spec() {
        let mut t = base_term();
        t.argv = vec!["claude".into(), "arg task".into()];
        t.title = "term title".into();
        t.status = Some(Status {
            app: Some("claude".into()),
            state: "working".into(),
            kind: None,
            title: Some("status title".into()),
            msg: Some("status msg".into()),
        });
        assert_eq!(task(&t), "arg task");

        t.argv = vec!["agy".into()];
        assert_eq!(task(&t), "status title");

        t.status.as_mut().unwrap().title = None;
        assert_eq!(task(&t), "term title");

        t.title.clear();
        assert_eq!(task(&t), "status msg");

        t.status.as_mut().unwrap().msg = None;
        assert_eq!(task(&t), "agy");
    }

    #[test]
    fn skips_ambiguous_subcommands_and_parses_codex_exec() {
        let mut t = base_term();
        t.argv = vec!["claude".into(), "mcp".into(), "list".into()];
        assert_eq!(launch_task(&t), None);

        t.argv = vec!["codex".into(), "--no-daemon".into(), "exec".into(), "run tests".into()];
        assert_eq!(launch_task(&t), Some("run tests".into()));
    }

    #[test]
    fn distinguishes_agents_from_plain_shells_and_processes() {
        // 1. 退出 agent 后回到 zsh：reported 仍为 true，但 status 为 None、前台为 zsh -> 非 agent
        let mut idle_zsh = base_term();
        idle_zsh.reported = true;
        idle_zsh.foreground = Some(Foreground {
            name: "zsh".into(),
            argv: vec!["/bin/zsh".into(), "-l".into()],
            cwd: PathBuf::from("/repo"),
            pid: None,
        });
        assert!(!is_agent(&idle_zsh));

        // 2. 已退出的 zsh：reported 为 true、status 为 None、live 为 false -> 非 agent
        let mut exited_zsh = base_term();
        exited_zsh.reported = true;
        exited_zsh.live = false;
        assert!(!is_agent(&exited_zsh));

        // 3. shell 中运行普通进程（vim / cargo / python3 server.py），reported 为 true 但 status 为 None -> 非 agent
        for fg in [
            Foreground {
                name: "vim".into(),
                argv: vec!["vim".into(), "main.rs".into()],
                cwd: PathBuf::from("/repo"),
                pid: None,
            },
            Foreground {
                name: "cargo".into(),
                argv: vec!["cargo".into(), "test".into()],
                cwd: PathBuf::from("/repo"),
                pid: None,
            },
            Foreground {
                name: "python3".into(),
                argv: vec!["python3".into(), "server.py".into()],
                cwd: PathBuf::from("/repo"),
                pid: None,
            },
        ] {
            let mut t = base_term();
            t.reported = true;
            t.foreground = Some(fg);
            assert!(!is_agent(&t), "plain process should not be agent: {:?}", t.foreground);
        }

        // 4. 直接启动的普通进程（无上报、非已知 agent）-> 非 agent
        let mut htop = base_term();
        htop.argv = vec!["htop".into()];
        assert!(!is_agent(&htop));

        // 5. macOS 上 Claude Code 的 fg.name 为版本号 `2.1.357`，fg.argv 为 `["claude"]`
        let mut versioned_claude = base_term();
        versioned_claude.foreground = Some(Foreground {
            name: "2.1.357".into(),
            argv: vec!["claude".into()],
            cwd: PathBuf::from("/repo"),
            pid: None,
        });
        assert!(is_known_agent(&versioned_claude));
        assert!(is_agent(&versioned_claude));
        assert_eq!(kind(&versioned_claude), "claude");

        // 6. shell 内有活跃状态上报 -> agent
        let mut active_agy = base_term();
        active_agy.reported = true;
        active_agy.status = Some(Status {
            app: Some("antigravity".into()),
            state: "working".into(),
            kind: None,
            title: None,
            msg: None,
        });
        assert!(is_agent(&active_agy));

        // 7. 已结束的直接启动已知 agent -> agent
        let mut finished_claude = base_term();
        finished_claude.argv = vec!["claude".into(), "fix".into()];
        finished_claude.live = false;
        assert!(is_agent(&finished_claude));

        // 8. 已结束的直接启动自定义 agent（曾上报状态）-> agent
        let mut finished_custom = base_term();
        finished_custom.argv = vec!["prime-agent".into(), "task".into()];
        finished_custom.reported = true;
        finished_custom.live = false;
        assert!(is_agent(&finished_custom));
    }

    #[test]
    fn job_returns_clean_task_title_or_none() {
        let mut bare = base_term();
        bare.argv = vec!["claude".into()];
        bare.title = "claude".into();
        assert_eq!(job(&bare), None);

        let mut shell_title = base_term();
        shell_title.argv = vec!["claude".into()];
        shell_title.title = "zsh".into();
        assert_eq!(job(&shell_title), None);

        let mut with_status_title = base_term();
        with_status_title.argv = vec!["claude".into()];
        with_status_title.status = Some(Status {
            app: Some("claude".into()),
            state: "working".into(),
            kind: None,
            title: Some("运行发布前测试".into()),
            msg: Some("ignored msg".into()),
        });
        assert_eq!(job(&with_status_title), Some("运行发布前测试".into()));

        let mut with_launch = with_status_title;
        with_launch.argv = vec!["claude".into(), "修复失败的布局测试".into()];
        assert_eq!(job(&with_launch), Some("修复失败的布局测试".into()));
    }
}
