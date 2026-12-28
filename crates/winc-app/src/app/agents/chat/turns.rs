//! 对话按轮次分块：结束的一轮把处理过程收成一行，末尾汇总改动的文件；工具调用可展开看命令、
//! 输出和改动。

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

use winc_agent::transcript::{ChatItem, FileChange, ToolDetail, ToolState};

use super::{ChatView, Row, ToolKind};
use crate::app::App;

/// 命令最多显示的行数。
const COMMAND_LINES: usize = 8;
/// 输出最多显示的行数，取末尾的。
const OUTPUT_LINES: usize = 12;
/// 改动最多显示的行数，取开头的。
const DIFF_LINES: usize = 24;

/// 列表中的一块。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Block {
    /// 一条消息或说明。
    Row(usize),
    /// 连续的工具调用。
    Tools {
        range: Range<usize>,
        /// 展开状态的键：前一条消息的地址，工具调用增加或完成时不变。
        key: usize,
    },
    /// 结束的一轮里，最后的回复之前的全部过程；展开时各块接在它后面。
    Worked {
        range: Range<usize>,
        key: usize,
        /// 从用户发出消息到最后的回复经过的毫秒数。
        ms: Option<i64>,
    },
    /// 结束的一轮里改动的文件，接在最后的回复 `reply` 后面。
    Changes {
        range: Range<usize>,
        key: usize,
        reply: usize,
    },
}

/// 展开状态的键由消息的地址加上这些数得来；地址是 8 的倍数，互不重复。
const TOOLS: usize = 1;
const WORKED: usize = 2;
const CHANGES: usize = 3;
const TOOL: usize = 4;

fn address(row: &Row) -> usize {
    Arc::as_ptr(&row.item) as usize
}

/// 展开状态的键 `key` 所属的消息的地址；为 0 时前面没有消息。
pub(super) fn key_owner(key: usize) -> usize {
    key & !7
}

/// 把各行按轮次分块。`working` 为真时最后一轮还没有结束，`open` 判断一个键是否已展开。
pub(crate) fn blocks(rows: &[Row], working: bool, open: impl Fn(usize) -> bool) -> Vec<Block> {
    let user = |i: &usize| matches!(&*rows[*i].item, ChatItem::User(_));
    let mut out = Vec::new();
    let mut start = 0;
    while start < rows.len() {
        let body = (start..rows.len()).find(|i| !user(i)).unwrap_or(rows.len());
        let end = (body..rows.len()).find(user).unwrap_or(rows.len());
        out.extend((start..body).map(Block::Row));
        let owner = body.checked_sub(1).map_or(0, |i| address(&rows[i]));
        let has_running = (body..end).any(|i| {
            matches!(
                &*rows[i].item,
                ChatItem::Tool {
                    state: ToolState::Running,
                    ..
                }
            )
        });
        let done = (end < rows.len() || !working) && !has_running;
        match final_reply(rows, body..end).filter(|_| done) {
            None => push_steps(&mut out, rows, body..end),
            Some(reply) => {
                let steps = body..reply;
                let folds = (rows[steps.clone()].iter())
                    .any(|row| matches!(&*row.item, ChatItem::Tool { .. } | ChatItem::Thinking(_)));
                let key = owner + WORKED;
                if folds {
                    let from = body.checked_sub(1).and_then(|i| rows[i].meta.timestamp_ms);
                    out.push(Block::Worked {
                        range: steps.clone(),
                        key,
                        ms: from
                            .zip(rows[reply].meta.timestamp_ms)
                            .map(|(from, to)| to - from)
                            .filter(|&ms| ms >= 1000),
                    });
                }
                if !folds || open(key) {
                    push_steps(&mut out, rows, steps.clone());
                }
                out.push(Block::Row(reply));
                if steps.clone().any(|i| !changed_files(&rows[i]).is_empty()) {
                    out.push(Block::Changes {
                        range: steps,
                        key: owner + CHANGES,
                        reply,
                    });
                }
                push_steps(&mut out, rows, reply + 1..end);
            }
        }
        start = end;
    }
    out
}

/// 一轮最后的回复；中断、出错或以工具调用结尾的一轮没有。
fn final_reply(rows: &[Row], turn: Range<usize>) -> Option<usize> {
    let mut reply = None;
    for i in turn {
        match &*rows[i].item {
            ChatItem::Assistant(_) => reply = Some(i),
            ChatItem::Thinking(_) | ChatItem::Tool { .. } => reply = None,
            ChatItem::Interrupted | ChatItem::Error(_) => return None,
            ChatItem::Compacted | ChatItem::User(_) => {}
        }
    }
    reply
}

/// 逐项列出 `range`，连续的工具调用合成一块。
fn push_steps(out: &mut Vec<Block>, rows: &[Row], range: Range<usize>) {
    let mut tools: Option<Range<usize>> = None;
    let flush = |out: &mut Vec<Block>, tools: Option<Range<usize>>| {
        if let Some(range) = tools {
            let owner = (range.start.checked_sub(1)).map_or(0, |i| address(&rows[i]));
            out.push(Block::Tools {
                range,
                key: owner + TOOLS,
            });
        }
    };
    for i in range {
        if matches!(&*rows[i].item, ChatItem::Tool { .. }) {
            tools = Some(tools.map_or(i, |t| t.start)..i + 1);
        } else {
            flush(out, tools.take());
            out.push(Block::Row(i));
        }
    }
    flush(out, tools);
}

/// 第 `at` 块是不是一轮中最后的回复；`working` 为真时最后一轮还没有结束。
pub(crate) fn last_of_turn(rows: &[Row], blocks: &[Block], at: usize, working: bool) -> bool {
    match blocks.get(at + 1) {
        None => !working,
        Some(Block::Row(next)) => !matches!(
            &*rows[*next].item,
            ChatItem::Assistant(_) | ChatItem::Thinking(_)
        ),
        Some(Block::Tools { .. }) => false,
        Some(Block::Changes { .. } | Block::Worked { .. }) => true,
    }
}

/// 这一行成功改动的文件。
fn changed_files(row: &Row) -> &[FileChange] {
    match (&*row.item, &row.meta.tool) {
        (
            ChatItem::Tool {
                state: ToolState::Done,
                ..
            },
            Some(detail),
        ) => &detail.files,
        _ => &[],
    }
}

/// 明细卡片中一行的样子。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardTone {
    Command,
    Output,
    Added,
    Removed,
    Context,
    /// 省略了多少行。
    Hidden(usize),
}

/// 工具调用展开后的卡片。
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ToolCard<'a> {
    pub(crate) lines: Vec<(CardTone, &'a str)>,
    /// 是命令：带标题和结束状态。
    pub(crate) shell: bool,
    pub(crate) exit_code: Option<i64>,
}

/// 明细里值得展开的内容。
fn card(detail: &ToolDetail) -> Option<ToolCard<'_>> {
    let mut lines = Vec::new();
    if !detail.diff.is_empty() {
        let all = detail.diff.lines().count();
        lines.extend(detail.diff.lines().take(DIFF_LINES).map(|line| {
            let tone = match line.as_bytes().first() {
                Some(b'+') => CardTone::Added,
                Some(b'-') => CardTone::Removed,
                _ => CardTone::Context,
            };
            (tone, line)
        }));
        if all > DIFF_LINES {
            lines.push((CardTone::Hidden(all - DIFF_LINES), ""));
        }
        return Some(ToolCard {
            lines,
            shell: false,
            exit_code: None,
        });
    }
    // 改动文件的工具，输出只是一句「已更新」。
    if !detail.files.is_empty() {
        return None;
    }
    let commands = detail.command.lines().count();
    lines.extend((detail.command.lines().take(COMMAND_LINES)).map(|l| (CardTone::Command, l)));
    if commands > COMMAND_LINES {
        lines.push((CardTone::Hidden(commands - COMMAND_LINES), ""));
    }
    let outputs = detail.output.lines().count();
    let skip = outputs.saturating_sub(OUTPUT_LINES);
    if skip > 0 {
        lines.push((CardTone::Hidden(skip), ""));
    }
    lines.extend((detail.output.lines().skip(skip)).map(|l| (CardTone::Output, l)));
    (!lines.is_empty()).then_some(ToolCard {
        lines,
        shell: commands > 0,
        exit_code: detail.exit_code,
    })
}

/// 一轮里改动的一个文件，同一文件的多次改动合在一起。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TurnChange {
    pub(crate) file: FileChange,
    /// 出处：第几行的第几个文件。
    pub(crate) at: (usize, usize),
}

impl ChatView {
    /// 第 `index` 行工具调用的明细。
    pub(crate) fn tool_detail(&self, index: usize) -> Option<&ToolDetail> {
        self.rows.get(index)?.meta.tool.as_deref()
    }

    /// 第 `index` 行工具调用展开后的卡片；没有可看的内容时为 `None`。
    pub(crate) fn tool_card(&self, index: usize) -> Option<ToolCard<'_>> {
        let kind = ToolKind::of(self.tool(index)?.0);
        // 读取的内容就是文件本身，计划另有列表。
        if matches!(kind, ToolKind::Read | ToolKind::Plan) {
            return None;
        }
        card(self.tool_detail(index)?)
    }

    /// 第 `index` 行工具调用的展开状态的键。
    pub(crate) fn tool_key(&self, index: usize) -> usize {
        address(&self.rows[index]) + TOOL
    }

    /// `range` 中改动的文件，按第一次改动的先后排列。
    pub(crate) fn turn_changes(&self, range: Range<usize>) -> Vec<TurnChange> {
        let mut out: Vec<TurnChange> = Vec::new();
        for row in range {
            for (n, file) in changed_files(&self.rows[row]).iter().enumerate() {
                if let Some(seen) = out.iter_mut().find(|c| c.file.path == file.path) {
                    seen.file.added += file.added;
                    seen.file.removed += file.removed;
                } else {
                    out.push(TurnChange {
                        file: file.clone(),
                        at: (row, n),
                    });
                }
            }
        }
        out
    }

    /// 展开包含第 `index` 行的那一轮，返回是否改变。
    pub(super) fn reveal_row(&mut self, index: usize) -> bool {
        let hidden =
            blocks(&self.rows, false, |_| false)
                .into_iter()
                .find_map(|block| match block {
                    Block::Worked { range, key, .. } if range.contains(&index) => Some(key),
                    _ => None,
                });
        hidden.is_some_and(|key| self.open.insert(key))
    }

    /// 刚结束的一轮默认收起；用户正往上翻看时保持展开，免得内容突然消失。
    pub(crate) fn settle_turn(&mut self, working: bool) {
        let ended = std::mem::replace(&mut self.was_working, working) && !working;
        if ended && !self.stick {
            let last = blocks(&self.rows, false, |_| false)
                .into_iter()
                .rev()
                .find_map(|block| match block {
                    Block::Worked { key, .. } => Some(key),
                    _ => None,
                });
            self.open.extend(last);
        }
    }

    /// 换成新读到的各行，工具调用完成后地址会变，展开状态跟着移过去。
    pub(super) fn replace_rows(&mut self, rows: Vec<Row>) {
        // 已展开工具按原消息、偏移及参数匹配。状态可以从运行变为完成。
        // 借用名称和摘要，避免每个工具重新扫描、复制整段历史。
        fn identity(row: &Row) -> Option<(Option<&str>, Option<u64>, &str, &str)> {
            let ChatItem::Tool { name, detail, .. } = row.item.as_ref() else {
                return None;
            };
            Some((row.meta.id.as_deref(), row.meta.byte_offset, name, detail))
        }
        if self.open.iter().any(|key| key & 7 == TOOL) {
            let mut opened = self
                .rows
                .iter()
                .filter(|row| self.open.contains(&(address(row) + TOOL)))
                .filter_map(identity)
                .collect::<std::collections::HashSet<_>>();
            for row in &rows {
                if opened.is_empty() {
                    break;
                }
                if identity(row).is_some_and(|id| opened.remove(&id)) {
                    self.open.insert(address(row) + TOOL);
                }
            }
        }
        self.geometry = None;
        self.rows = rows;
        self.update_timeline();
    }

    /// 正在进行的一轮已经用了多少秒。
    pub(crate) fn elapsed(&self) -> Option<i64> {
        let sent = (self.rows.iter().rev())
            .find(|row| matches!(&*row.item, ChatItem::User(_)))?
            .meta
            .timestamp_ms?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        let ms = now.as_millis() as i64 - sent;
        // 时钟不一致或隔了很久才继续的对话不显示。
        (1000..86_400_000).contains(&ms).then_some(ms)
    }
}

/// 把毫秒数写成 `45s`、`2m 34s`、`1h 3m`。
pub(crate) fn duration(ms: i64) -> String {
    let secs = ms / 1000;
    match (secs / 3600, secs / 60 % 60, secs % 60) {
        (0, 0, s) => format!("{s}s"),
        (0, m, s) => format!("{m}m {s}s"),
        (h, m, _) => format!("{h}h {m}m"),
    }
}

impl App {
    /// 记下鼠标所在的消息及悬停链接；消息操作按钮只在该行悬停时显示，链接悬停时加亮下划线。
    pub(in crate::app) fn track_chat_row(&mut self) {
        let (x, y) = self.pointer.mouse;
        let target = self
            .pointer
            .cursor_inside
            .then(|| self.chat_at(x, y))
            .flatten();
        let mut redraw = false;
        // 指针可从一个后台窗格直接移到另一个，旧窗格的操作条也要消失。
        for (address, view) in &mut self.agents.chat.views {
            if target.as_ref().is_none_or(|(_, addr)| addr != address) {
                redraw |= view.hover_row.take().is_some();
                redraw |= view.hover_link.take().is_some();
            }
        }
        if let Some((_, address)) = target {
            let link = match self.background_pane_at(x, y) {
                Some(pane) => self.with_pane(pane, |app| app.chat_link_at(x, y)),
                None => self.chat_link_at(x, y),
            };
            if let Some(view) = self.agents.chat.views.get_mut(&address) {
                let row = view
                    .hover_rows
                    .iter()
                    .find(|(_, rect)| rect.contains(x, y))
                    .map(|&(key, _)| key);
                if view.hover_row != row || view.hover_link != link {
                    view.hover_row = row;
                    view.hover_link = link;
                    redraw = true;
                }
            }
        }
        if redraw {
            self.request_redraw();
        }
    }

    /// 打开第 `row` 行工具调用改动的第 `file` 个文件。
    pub(super) fn open_chat_change(&mut self, address: &str, row: usize, file: usize) {
        let path = (self.agents.chat.views.get(address))
            .and_then(|view| view.tool_detail(row)?.files.get(file))
            .map(|file| PathBuf::from(&file.path));
        let Some(path) = path else {
            return;
        };
        let path = match self.chat_cwd(address) {
            Some(cwd) => cwd.join(path),
            None => path,
        };
        if winc_backend::fs::is_file(&path) {
            self.open_path(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use winc_agent::transcript::ItemMeta;

    use super::*;

    fn row(item: ChatItem, secs: i64) -> Row {
        Row {
            item: Arc::new(item),
            doc: None,
            meta: ItemMeta {
                timestamp_ms: Some(secs * 1000),
                ..ItemMeta::default()
            },
        }
    }

    fn edit(path: &str, added: usize, state: ToolState) -> Row {
        let mut row = row(
            ChatItem::Tool {
                name: "Edit".into(),
                detail: path.into(),
                state,
            },
            1,
        );
        row.meta.tool = Some(Arc::new(ToolDetail {
            files: vec![FileChange {
                path: path.into(),
                added,
                removed: 1,
            }],
            ..ToolDetail::default()
        }));
        row
    }

    fn said(text: &str, secs: i64) -> Row {
        row(ChatItem::Assistant(text.into()), secs)
    }

    #[test]
    fn expanded_tool_follows_metadata_through_reordering_and_completion() {
        let mut view = ChatView::default();
        let mut old = edit("a.rs", 0, ToolState::Running);
        old.meta.byte_offset = Some(8);
        view.replace_rows(vec![old]);
        view.open.insert(view.tool_key(0));
        let mut finished = edit("a.rs", 1, ToolState::Done);
        finished.meta.byte_offset = Some(8);
        view.replace_rows(vec![edit("a.rs", 0, ToolState::Done), finished]);
        assert!(!view.open.contains(&view.tool_key(0)));
        assert!(view.open.contains(&view.tool_key(1)));
    }

    #[test]
    fn finished_turns_fold_everything_before_the_reply() {
        let rows = vec![
            row(ChatItem::User("改".into()), 0),
            said("先看看", 1),
            edit("a.rs", 2, ToolState::Done),
            edit("a.rs", 3, ToolState::Done),
            edit("b.rs", 9, ToolState::Failed),
            said("好了", 154),
        ];
        let running = blocks(&rows, true, |_| false);
        assert!(!running.iter().any(|b| matches!(b, Block::Worked { .. })));
        let done = blocks(&rows, false, |_| false);
        assert!(matches!(
            &done[..],
            [
                Block::Row(0),
                Block::Worked {
                    range: Range { start: 1, end: 5 },
                    ms: Some(154_000),
                    ..
                },
                Block::Row(5),
                Block::Changes { reply: 5, .. },
            ]
        ));
        assert_eq!(blocks(&rows, false, |_| true).len(), 6);

        // 同一文件的改动合在一起，失败的不算。
        let mut view = ChatView::default();
        view.replace_rows(rows);
        let changes = view.turn_changes(1..5);
        assert_eq!(changes.len(), 1);
        assert_eq!((changes[0].file.added, changes[0].file.removed), (5, 2));
        assert!(view.reveal_row(2) && !view.reveal_row(2));
    }

    #[test]
    fn interrupted_failed_and_plain_turns_stay_open() {
        for last in [
            ChatItem::Interrupted,
            ChatItem::Error("断开".into()),
            ChatItem::Thinking("还没说完".into()),
        ] {
            let rows = vec![
                row(ChatItem::User("改".into()), 0),
                edit("a.rs", 1, ToolState::Done),
                said("好了", 5),
                row(last, 6),
            ];
            let all = blocks(&rows, false, |_| false);
            assert!(!all.iter().any(|b| matches!(b, Block::Worked { .. })));
        }
        let rows = vec![row(ChatItem::User("你好".into()), 0), said("你好", 2)];
        let all = blocks(&rows, false, |_| false);
        assert_eq!(all, [Block::Row(0), Block::Row(1)]);
    }

    #[test]
    fn a_tool_stays_open_after_it_finishes() {
        let mut view = ChatView::default();
        view.replace_rows(vec![edit("a.rs", 1, ToolState::Running)]);
        view.open.insert(view.tool_key(0));
        view.replace_rows(vec![edit("a.rs", 1, ToolState::Done)]);
        assert!(view.open.contains(&view.tool_key(0)));
    }

    #[test]
    fn a_turn_that_ends_while_reading_history_stays_open() {
        let rows = || {
            vec![
                row(ChatItem::User("改".into()), 0),
                edit("a.rs", 1, ToolState::Done),
                said("好了", 5),
            ]
        };
        for stick in [true, false] {
            let mut view = ChatView::default();
            view.replace_rows(rows());
            view.stick = stick;
            view.settle_turn(true);
            view.settle_turn(false);
            assert_eq!(view.open.is_empty(), stick);
        }
    }

    #[test]
    fn long_output_keeps_its_end() {
        let detail = ToolDetail {
            command: "make".into(),
            output: (0..20).map(|i| format!("{i}\n")).collect(),
            ..ToolDetail::default()
        };
        let card = card(&detail).unwrap();
        assert_eq!(card.lines[1], (CardTone::Hidden(8), ""));
        assert_eq!(card.lines.last(), Some(&(CardTone::Output, "19")));
        assert_eq!(duration(154_000), "2m 34s");
        assert_eq!(duration(3_780_000), "1h 3m");
    }
}
