//! `⌘P` 面板里文件以外的行：找 agent、执行命令，以及把输入的一句话交给新的 agent。

use winc_i18n::t;
use winc_keymap::Action;

use super::list::waiting_since;
use crate::app::App;
use crate::app::input::palette::{palette, search_palette};

/// `Picker::hits` 中从这个值起是 `Picker::work` 的下标，之前是文件表的下标。
const WORK_ROW_BASE: usize = usize::MAX / 2;
/// 排在其他内容之前的文件最多几个。
const FILES_FIRST: usize = 6;
/// agent、命令各最多列出几个。
const EACH_MAX: usize = 4;

/// 文件以外的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkItem {
    /// 只有「交给 agent」可选时排在第一行的说明：直接按回车不会误启动 agent。
    NoMatch,
    /// 打开一个 agent。
    Agent {
        /// 终端地址。
        address: String,
        /// 任务名。
        name: String,
        /// 状态的文字。
        state: &'static str,
        /// 图标标识。
        icon: Option<&'static str>,
    },
    /// 执行一个命令。
    Command(Action),
    /// 启动 agent，并把输入的内容作为任务交给它。
    Task {
        /// 启动命令。
        command: String,
        /// 命令的简称。
        label: String,
        /// 图标标识。
        icon: Option<&'static str>,
        /// 任务。
        text: String,
    },
}

impl App {
    /// 返回 `Picker::hits` 中的 `index` 对应的非文件行；是文件时为 `None`。
    pub(crate) fn work_row(&self, index: usize) -> Option<&WorkItem> {
        self.overlays
            .picker
            .work
            .get(index.checked_sub(WORK_ROW_BASE)?)
    }

    /// 在已经列出的文件中加入 agent、命令和「交给 agent」。
    ///
    /// 没有输入时不加：`⌘P` 加回车仍是切回上一个文件。
    pub(in crate::app) fn add_work_rows(&mut self) {
        self.overlays.picker.work.clear();
        let text = self.overlays.picker.input.text().trim().to_owned();
        let position = self.overlays.picker.goto.is_some();
        if !self.workbench_shown() || text.is_empty() || position {
            return;
        }
        self.ensure_agent_commands_probed();
        let query = text.to_lowercase();
        let mut found: Vec<(u64, WorkItem)> = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            (reg.iter())
                .filter(|t| winc_agent::tree::is_candidate(t, reg.terminals()))
                .filter_map(|t| {
                    let short = winc_agent::describe::name(t);
                    let name = winc_agent::describe::job(t).unwrap_or_else(|| short.clone());
                    let hay = format!("{name} {short} {}", t.address).to_lowercase();
                    let item = WorkItem::Agent {
                        address: t.address.clone(),
                        name,
                        state: crate::view::agents::state_word(t.state()),
                        icon: winc_agent::describe::icon_kind(t),
                    };
                    hay.contains(&query).then(|| (waiting_since(t), item))
                })
                .collect()
        };
        found.sort_by_key(|(since, _)| std::cmp::Reverse(*since));
        let mut matched: Vec<WorkItem> = (found.into_iter().take(EACH_MAX))
            .map(|(_, item)| item)
            .collect();
        // 一个字母几乎命中全部命令，至少两个字符才列。
        if text.chars().count() >= 2 {
            let commands: Vec<WorkItem> = (search_palette(&text).into_iter())
                .filter_map(|i| palette().get(i).copied())
                .filter(|&action| self.action_available(action))
                .take(EACH_MAX)
                .map(WorkItem::Command)
                .collect();
            matched.extend(commands);
        }
        let tasks: Vec<WorkItem> = (self.agents.launch_commands.iter())
            .filter(|item| matches!(item.icon, Some("claude" | "codex")))
            .map(|item| WorkItem::Task {
                command: item.command.clone(),
                label: item.label.clone(),
                icon: item.icon,
                text: text.clone(),
            })
            .collect();

        let picker = &mut self.overlays.picker;
        if picker.hits.is_empty() && matched.is_empty() && !tasks.is_empty() {
            matched.push(WorkItem::NoMatch);
        }
        matched.extend(tasks);
        let at = picker.hits.len().min(FILES_FIRST);
        let rows = WORK_ROW_BASE..WORK_ROW_BASE + matched.len();
        picker.hits.splice(at..at, rows);
        picker.work = matched;
    }

    /// 选中的是非文件行时执行它，返回是否已处理。
    pub(in crate::app) fn accept_work_row(&mut self) -> bool {
        let picker = &self.overlays.picker;
        let Some(item) = (picker.hits.get(picker.selected))
            .and_then(|&index| self.work_row(index))
            .cloned()
        else {
            return false;
        };
        if item == WorkItem::NoMatch {
            return true;
        }
        self.close_picker();
        match item {
            WorkItem::NoMatch => {}
            WorkItem::Agent { address, .. } => {
                let term = {
                    let hub = self.agents_hub();
                    let hub = hub.borrow();
                    hub.registry().get(&address).cloned()
                };
                if let Some(term) = term {
                    self.go_to_agent(&term);
                }
            }
            WorkItem::Command(action) => self.run_palette_action(action),
            WorkItem::Task { command, text, .. } => {
                self.launch_agent_with_task(&command, Some(&text));
            }
        }
        true
    }
}

impl WorkItem {
    /// 这一行的文字和右端的说明。
    pub(crate) fn labels(&self) -> (String, String) {
        match self {
            Self::NoMatch => (
                t!("workspace-picker-no-matching-files").to_owned(),
                String::new(),
            ),
            Self::Agent { name, state, .. } => (name.clone(), (*state).to_owned()),
            Self::Command(action) => (
                action.title().to_owned(),
                winc_keymap::shortcut(*action).unwrap_or_default(),
            ),
            Self::Task { label, text, .. } => (
                t!("agents-give-task", name = label.as_str(), task = text.as_str()),
                String::new(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::agents::AgentLaunchItem;
    use crate::app::snapshot;

    #[test]
    fn a_sentence_needs_a_second_step_to_start_an_agent() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.launch_probed = true;
        app.agents.launch_commands = vec![AgentLaunchItem {
            label: "claude-code".into(),
            command: "claude".into(),
            icon: Some("claude"),
        }];
        app.overlays.picker.hits.clear();
        app.overlays.picker.input.set_text("修好登录页的 zzqqxx");
        app.add_work_rows();
        let rows: Vec<_> = (app.overlays.picker.hits.iter())
            .filter_map(|&i| app.work_row(i))
            .collect();
        assert_eq!(rows[0], &WorkItem::NoMatch);
        assert!(matches!(rows[1], WorkItem::Task { .. }));
        assert!(app.accept_work_row());
    }
}
