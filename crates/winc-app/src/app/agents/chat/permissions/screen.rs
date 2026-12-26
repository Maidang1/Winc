//! 只接受当前屏幕底部、带唯一光标和确认提示的连续编号菜单。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Screen {
    pub(crate) body: String,
    pub(crate) options: Vec<String>,
    pub(crate) cursor: usize,
    pub(crate) modes: bool,
}

fn option(line: &str) -> Option<(bool, usize, &str)> {
    let s = line.trim();
    let body = s.strip_prefix(['›', '❯', '>']).map(str::trim_start);
    let (n, text) = body.unwrap_or(s).split_once(". ")?;
    let n = n.parse::<usize>().ok()?;
    let text = text.trim();
    (!text.is_empty() && (1..=20).contains(&n)).then_some((body.is_some(), n, text))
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
        let footer = lines.pop()?.to_lowercase();
        if !(footer.contains("esc")
            && (footer.contains("enter")
                || footer.contains("cancel")
                || footer.contains("back")
                || footer.contains("取消")))
        {
            return None;
        }
        let at = lines
            .iter()
            .rposition(|line| matches!(option(line), Some((_, 1, _))))?;
        let mut options: Vec<String> = Vec::new();
        let mut cursor = None;
        for line in &lines[at..] {
            if let Some((selected, n, label)) = option(line) {
                if n != options.len() + 1 || (selected && cursor.replace(n - 1).is_some()) {
                    return None;
                }
                options.push(label.to_string());
            } else {
                if line.starts_with(['›', '❯', '>']) {
                    return None;
                }
                let label = options.last_mut()?;
                label.push(' ');
                label.push_str(line);
            }
        }
        if options.len() < 2 {
            return None;
        }
        let header = &lines[..at];
        let modes = matches!(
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
            cursor: cursor?,
            modes,
        })
    }

    pub(super) fn same_question(&self, other: &Self) -> bool {
        self.modes == other.modes && self.options == other.options && self.body == other.body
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
        assert!(p.body.contains("$ pwd"));
        assert!(!p.same_question(&Screen::parse(&text.replace("$ pwd", "  $ pwd")).unwrap()));
        assert!(!p.same_question(&Screen::parse(&text.replace("pwd", "ls")).unwrap()));
        assert!(Screen::parse(&format!("{text}\n› new prompt")).is_none());
        assert!(Screen::parse(&text.replace("› 1.", "1.")).is_none());
        assert!(Screen::parse(&text.replace("  2.", "› 2.")).is_none());
        assert!(Screen::parse(&text.replace("  2.", "  4.")).is_none());
        let claude=Screen::parse("Bash command\n pwd\nDo you want to proceed?\n❯ 1. Yes\n 2. No\nEsc to cancel · Tab to amend").unwrap();
        assert!(claude.body.contains("pwd"));
    }
}
