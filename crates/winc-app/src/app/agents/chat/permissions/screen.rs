//! 只接受当前屏幕底部、带唯一光标和确认提示的连续编号菜单或多选勾选列表。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Screen {
    pub(crate) body: String,
    pub(crate) options: Vec<String>,
    /// 多选提示中可勾选的选项为 `Some(bool)`，不可勾选的（如 Trailing `Other`）为 `None`。
    pub(crate) checked: Vec<Option<bool>>,
    pub(crate) cursor: usize,
    pub(crate) modes: bool,
    pub(crate) multi: bool,
}

/// 解析常见 TUI 复选框前缀，要求其后为空白或字符串结尾。
fn strip_checkbox(s: &str) -> Option<(bool, &str)> {
    const UNCHECKED: &[&str] = &["[ ]", "☐", "□", "▫", "◯", "○", "( )"];
    const CHECKED: &[&str] = &[
        "[x]", "[X]", "[✓]", "[✔]", "[*]", "☑", "☒", "■", "▪", "◉", "●", "(x)", "(X)",
    ];
    for &(list, value) in &[(UNCHECKED, false), (CHECKED, true)] {
        for &tok in list {
            if let Some(rest) = s.strip_prefix(tok)
                && (rest.is_empty() || rest.starts_with(char::is_whitespace))
            {
                return Some((value, rest.trim_start()));
            }
        }
    }
    None
}

/// 解析一行编号选项：支持 `1. [ ] 标签` 与 `[ ] 1. 标签` 两种顺序。
fn option(line: &str) -> Option<(bool, usize, Option<bool>, &str)> {
    let s = line.trim();
    let body = s.strip_prefix(['›', '❯', '>']).map(str::trim_start);
    let inner = body.unwrap_or(s);
    if let Some((chk, after_chk)) = strip_checkbox(inner)
        && let Some((n_str, text)) = after_chk.split_once(". ")
        && let Ok(n) = n_str.parse::<usize>()
        && (1..=20).contains(&n)
    {
        let text = text.trim();
        return (!text.is_empty()).then_some((body.is_some(), n, Some(chk), text));
    }
    let (n, rest) = inner.split_once(". ")?;
    let n = n.parse::<usize>().ok()?;
    if !(1..=20).contains(&n) {
        return None;
    }
    let (checked, text) = match strip_checkbox(rest.trim_start()) {
        Some((chk, label)) => (Some(chk), label.trim()),
        None => (None, rest.trim()),
    };
    (!text.is_empty()).then_some((body.is_some(), n, checked, text))
}

/// 解析无编号的复选框行：`❯ [ ] 标签` / `  [x] 标签`。
fn checkbox_option(line: &str) -> Option<(bool, bool, &str)> {
    let s = line.trim();
    let body = s.strip_prefix(['›', '❯', '>']).map(str::trim_start);
    let (checked, rest) = strip_checkbox(body.unwrap_or(s))?;
    let text = rest.trim();
    (!text.is_empty()).then_some((body.is_some(), checked, text))
}

fn footer_hints_multi(footer: &str) -> bool {
    let has_space = footer.contains("space") || footer.contains("空格") || footer.contains('␣');
    let has_toggle = footer.contains("toggle")
        || footer.contains("select")
        || footer.contains("check")
        || footer.contains("choose")
        || footer.contains("mark")
        || footer.contains("切换")
        || footer.contains("勾选")
        || footer.contains("多选")
        || footer.contains("选择");
    has_space && has_toggle
}

fn looks_like_shortcut_line(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("space")
        || lower.contains("空格")
        || lower.contains('␣')
        || lower.contains("↑/↓")
        || lower.contains("arrow")
        || lower.contains("tab to")
        || lower.contains("enter to")
}

impl Screen {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let raw: Vec<_> = text.lines().collect();
        // 菜单定位忽略排版空白，命令展示和校验保留原始缩进及空行。
        let (indices, mut lines): (Vec<_>, Vec<_>) = raw
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.trim()))
            .filter(|(_, s)| !s.is_empty() && !s.chars().all(|c| matches!(c, '─' | '━' | ' ')))
            .unzip();
        let mut footer = lines.pop()?.to_lowercase();
        if footer.starts_with(['›', '❯', '>']) {
            return None;
        }
        // 兼容两行折行的页脚提示（例如上一行写 `Space to toggle`，末行写 `Enter to submit · Esc to cancel`）。
        if looks_like_shortcut_line(&footer)
            && let Some(prev) = lines.last().copied()
            && option(prev).is_none()
            && checkbox_option(prev).is_none()
            && !prev.starts_with(['›', '❯', '>'])
            && looks_like_shortcut_line(prev)
        {
            let prev = lines.pop().unwrap().to_lowercase();
            footer = format!("{prev} {footer}");
        }
        if !(footer.contains("esc")
            && (footer.contains("enter")
                || footer.contains("cancel")
                || footer.contains("back")
                || footer.contains("取消")))
        {
            return None;
        }
        let footer_multi = footer_hints_multi(&footer);

        // 优先尝试连续编号列表；找不到时回退到无编号连续复选框列表。
        let parsed = if let Some(at) = lines
            .iter()
            .rposition(|line| matches!(option(line), Some((_, 1, _, _))))
        {
            let mut options: Vec<String> = Vec::new();
            let mut checked: Vec<Option<bool>> = Vec::new();
            let mut cursor = None;
            for line in &lines[at..] {
                if let Some((selected, n, chk, label)) = option(line) {
                    if n != options.len() + 1 || (selected && cursor.replace(n - 1).is_some()) {
                        return None;
                    }
                    options.push(label.to_string());
                    checked.push(chk);
                } else {
                    if line.starts_with(['›', '❯', '>']) {
                        return None;
                    }
                    let label = options.last_mut()?;
                    label.push(' ');
                    label.push_str(line);
                }
            }
            (at, options, checked, cursor)
        } else {
            // 回溯底部连续的复选框行，允许选项间存在 1–2 行非光标、非问句的换行续行。
            let chk_indices: Vec<usize> = lines
                .iter()
                .enumerate()
                .filter_map(|(i, l)| checkbox_option(l).is_some().then_some(i))
                .collect();
            let mut at = *chk_indices.last()?;
            for &prev in chk_indices.iter().rev().skip(1) {
                let gap = at - prev;
                let valid_gap = gap <= 3
                    && lines[prev + 1..at].iter().all(|l| {
                        !l.starts_with(['›', '❯', '>']) && !l.ends_with(['?', '？', ':', '：'])
                    });
                if valid_gap {
                    at = prev;
                } else {
                    break;
                }
            }
            let mut options: Vec<String> = Vec::new();
            let mut checked: Vec<Option<bool>> = Vec::new();
            let mut cursor = None;
            for line in &lines[at..] {
                if let Some((selected, chk, label)) = checkbox_option(line) {
                    let idx = options.len();
                    if selected && cursor.replace(idx).is_some() {
                        return None;
                    }
                    options.push(label.to_string());
                    checked.push(Some(chk));
                } else {
                    if line.starts_with(['›', '❯', '>']) {
                        return None;
                    }
                    let label = options.last_mut()?;
                    label.push(' ');
                    label.push_str(line);
                }
            }
            (at, options, checked, cursor)
        };

        let (at, options, checked, cursor) = parsed;
        if options.len() < 2 {
            return None;
        }
        let multi = checked.iter().any(Option::is_some);
        // 安全护栏：页脚提示多选切换但未能解析出任何复选框时拒绝解析，避免误当单选直接回车。
        if footer_multi && !multi {
            return None;
        }
        let header = &lines[..at];
        let modes = !multi
            && matches!(
                header.last().copied(),
                Some(
                    "Update Model Permissions"
                        | "Select Approval Mode"
                        | "Select Permissions"
                        | "Update Permissions"
                        | "更新模型权限"
                )
            );
        let start = if modes {
            at - 1
        } else {
            header
                .iter()
                .rposition(|s| {
                    s.starts_with("Would you like to ")
                        || s.starts_with("Do you want to allow ")
                        || s.starts_with("Bash command")
                        || s.starts_with("Edit file")
                        || s.starts_with("Create file")
                        || s.starts_with("Allow full access")
                        || s.starts_with("Enable full access")
                        || s.starts_with("Confirm full access")
                        || s.starts_with("是否允许")
                })
                .unwrap_or_else(|| {
                    header
                        .iter()
                        .rposition(|s| s.starts_with("› ") || s.starts_with("❯ "))
                        .map_or(0, |i| i + 1)
                })
        };
        let body = raw
            .get(indices[start]..indices[at])?
            .join("\n")
            .trim_end()
            .to_owned();
        if body.is_empty() {
            return None;
        }
        Some(Self {
            body,
            options,
            checked,
            cursor: cursor?,
            modes,
            multi,
        })
    }

    pub(super) fn same_question(&self, other: &Self) -> bool {
        self.modes == other.modes
            && self.multi == other.multi
            && self.options == other.options
            && self.body == other.body
            && self
                .checked
                .iter()
                .map(Option::is_some)
                .eq(other.checked.iter().map(Option::is_some))
    }
}

pub(crate) fn mode(raw: &str) -> Option<&'static str> {
    let name = raw
        .split("  ")
        .next()?
        .trim()
        .trim_end_matches(" (current)")
        .trim();
    match name {
        "Ask for approval" | "Default" | "每次确认" => Some("default"),
        "Approve for me" | "Auto" | "自动模式" => Some("auto"),
        "Full Access" | "Full access" | "完全授权" => Some("bypassPermissions"),
        "Read Only" | "Read only" | "只读" => Some("read-only"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recognizes_current_question_only() {
        let text = ">_ Codex\n› test\nWould you like to run the following command?\nReason: test\n$ pwd\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for\n     commands that start with pwd (p)\n  3. No, and tell Codex what to do differently (esc)\nPress enter to confirm or esc to cancel";
        let p = Screen::parse(text).unwrap();
        assert_eq!(p.cursor, 0);
        assert_eq!(p.options.len(), 3);
        assert!(!p.multi);
        assert!(p.body.contains("$ pwd"));
        assert!(!p.same_question(&Screen::parse(&text.replace("$ pwd", "  $ pwd")).unwrap()));
        assert!(!p.same_question(&Screen::parse(&text.replace("pwd", "ls")).unwrap()));
        assert!(Screen::parse(&format!("{text}\n› new prompt")).is_none());
        assert!(Screen::parse(&text.replace("› 1.", "1.")).is_none());
        assert!(Screen::parse(&text.replace("  2.", "› 2.")).is_none());
        assert!(Screen::parse(&text.replace("  2.", "  4.")).is_none());
        let claude = Screen::parse("Bash command\n pwd\nDo you want to proceed?\n❯ 1. Yes\n 2. No\nEsc to cancel · Tab to amend").unwrap();
        assert!(claude.body.contains("pwd"));
        assert!(!claude.multi);
    }

    #[test]
    fn parses_numbered_and_unicode_multiselect_prompts() {
        let ascii = "Which features should be enabled?\n❯ 1. [ ] Links\n  2. [x] Tables\n  3. [ ] Alerts\nSpace to toggle · Enter to submit · Esc to cancel";
        let s = Screen::parse(ascii).unwrap();
        assert!(s.multi);
        assert!(!s.modes);
        assert_eq!(s.cursor, 0);
        assert_eq!(s.options, vec!["Links", "Tables", "Alerts"]);
        assert_eq!(s.checked, vec![Some(false), Some(true), Some(false)]);

        // Toggling a checkbox keeps `same_question` true.
        let toggled = ascii.replace("1. [ ] Links", "1. [x] Links");
        let s2 = Screen::parse(&toggled).unwrap();
        assert!(s.same_question(&s2));
        assert_eq!(s2.checked, vec![Some(true), Some(true), Some(false)]);

        let unicode = "Select items\n› 1. ☐ Alpha\n  2. ☑ Beta\nEnter to confirm · Esc to cancel";
        let u = Screen::parse(unicode).unwrap();
        assert!(u.multi);
        assert_eq!(u.options, vec!["Alpha", "Beta"]);
        assert_eq!(u.checked, vec![Some(false), Some(true)]);
    }

    #[test]
    fn parses_prefix_order_unnumbered_and_mixed_other() {
        let prefix = "Pick options\n❯ [ ] 1. First\n  [x] 2. Second\nSpace to toggle · Enter to confirm · Esc to cancel";
        let p = Screen::parse(prefix).unwrap();
        assert!(p.multi);
        assert_eq!(p.options, vec!["First", "Second"]);
        assert_eq!(p.checked, vec![Some(false), Some(true)]);

        let unnumbered = "Pick options\n❯ [ ] One\n  [x] Two\n  [ ] Three\nSpace to toggle · Enter to submit · Esc to cancel";
        let u = Screen::parse(unnumbered).unwrap();
        assert!(u.multi);
        assert_eq!(u.cursor, 0);
        assert_eq!(u.options, vec!["One", "Two", "Three"]);
        assert_eq!(u.checked, vec![Some(false), Some(true), Some(false)]);

        let mixed = "Pick options\n❯ 1. [ ] Option A\n  2. [ ] Option B\n  3. Other\nSpace to toggle · Enter to submit · Esc to cancel";
        let m = Screen::parse(mixed).unwrap();
        assert!(m.multi);
        assert_eq!(m.options, vec!["Option A", "Option B", "Other"]);
        assert_eq!(m.checked, vec![Some(false), Some(false), None]);
    }

    #[test]
    fn rejects_unparsed_multiselect_footer_without_checkboxes() {
        let ambiguous = "Pick options\n❯ 1. Alpha\n  2. Beta\nSpace to toggle · Enter to submit · Esc to cancel";
        assert!(Screen::parse(ambiguous).is_none());
    }

    #[test]
    fn parses_wrapped_unnumbered_options_and_two_line_footer() {
        let wrapped = "Choose modules:\n❯ [ ] First long option\n      continuation line\n  [x] Second option\nSpace to toggle\nEnter to submit · Esc to cancel";
        let s = Screen::parse(wrapped).unwrap();
        assert!(s.multi);
        assert_eq!(s.cursor, 0);
        assert_eq!(
            s.options,
            vec!["First long option continuation line", "Second option"]
        );
        assert_eq!(s.checked, vec![Some(false), Some(true)]);

        let two_line_ambiguous = "Choose modules:\n❯ 1. Alpha\n  2. Beta\nSpace to toggle\nEnter to submit · Esc to cancel";
        assert!(Screen::parse(two_line_ambiguous).is_none());
    }
}
