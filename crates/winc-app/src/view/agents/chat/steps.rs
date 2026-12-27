//! 一轮里的处理过程：工具调用、命令和改动的明细卡片、改动文件汇总、思考过程与流光状态文字。
//!
//! 每一步是一行不带底色的文字，鼠标移上去才在末尾显示展开箭头。

use super::*;
use crate::app::agents::chat::turns::{CardTone, ToolCard, TurnChange, duration};

/// 明细卡片一行的高度。
const LINE_H: f32 = 18.0;
/// 卡片标题行与状态行的高度。
const CARD_HEAD: f32 = 30.0;
const CARD_FOOT: f32 = 26.0;
/// 卡片内边距。
const CARD_PAD: f32 = 8.0;
/// 卡片与它上下各行的距离。
const CARD_GAP: (f32, f32) = (4.0, 8.0);
/// 「已处理」一行的高度，含下面的细线。
pub(super) const WORKED_H: f32 = 34.0;
/// 改动汇总卡片的标题行与文件行高度。
const FILES_HEAD: f32 = 40.0;
const FILE_H: f32 = 32.0;
/// 改动的文件超过几个时先只显示这么多。
const FILES_SHOWN: usize = 4;

impl Paint<'_> {
    /// 一段正在进行的状态文字，一道亮光从左向右扫过，之后只重画 `row` 里这一段。返回末尾。
    pub(super) fn shimmer(
        &self,
        app: &App,
        frame: &mut Frame<'_>,
        x: f32,
        row: Rect,
        text: &str,
        clip: Rect,
    ) -> f32 {
        let p = &*self.palette;
        let end = ui_text_small(frame, app, x, row, text, p.text_muted, clip);
        app.note_agent_spinner(Rect::new(x, row.y, end - x, row.h), clip);
        if cfg!(test) || !app.animations_on() {
            return end;
        }
        // 每两秒扫过一次，两端各留一段，亮光完全移出后再回来。
        let phase = (icons::spin_turn() / SPIN_SPEED / 2.0).fract();
        let mid = x - 40.0 + (end - x + 80.0) * phase;
        for (half, alpha) in [(28.0, 0.25), (18.0, 0.35), (8.0, 0.5)] {
            let band = Rect::new(mid - half, row.y, half * 2.0, row.h).intersect(clip);
            if band.w > 0.0 {
                ui_text_small(frame, app, x, row, text, p.text.alpha(alpha), band);
            }
        }
        end
    }
}

fn card_height(card: &ToolCard<'_>) -> f32 {
    let frame = if card.shell {
        CARD_HEAD + CARD_FOOT
    } else {
        CARD_PAD * 2.0
    };
    card.lines.len() as f32 * LINE_H + frame + CARD_GAP.0 + CARD_GAP.1
}

/// 一次工具调用的高度，含展开的卡片。
fn tool_height(view: &ChatView, index: usize) -> f32 {
    let card = (view.open.contains(&view.tool_key(index)))
        .then(|| view.tool_card(index))
        .flatten();
    TOOL_H + card.map_or(0.0, |card| card_height(&card))
}

/// 一组连续的工具调用的高度。
pub(super) fn tools_height(view: &ChatView, range: std::ops::Range<usize>, key: usize) -> f32 {
    if range.len() == 1 {
        tool_height(view, range.start)
    } else if view.open.contains(&key) {
        TOOL_H + range.map(|i| tool_height(view, i)).sum::<f32>()
    } else {
        TOOL_H
    }
}

/// 工具名的说法。
fn verb(kind: ToolKind, name: &str, running: bool) -> &str {
    match (kind, running) {
        (ToolKind::Read, false) => t!("agents-tool-read"),
        (ToolKind::Read, true) => t!("agents-tool-read-running"),
        (ToolKind::Edit, false) => t!("agents-tool-edit"),
        (ToolKind::Edit, true) => t!("agents-tool-edit-running"),
        (ToolKind::Run, false) => t!("agents-tool-run"),
        (ToolKind::Run, true) => t!("agents-tool-run-running"),
        (ToolKind::Search, false) => t!("agents-tool-search"),
        (ToolKind::Search, true) => t!("agents-tool-search-running"),
        (ToolKind::Web, false) => t!("agents-tool-web"),
        (ToolKind::Web, true) => t!("agents-tool-web-running"),
        (ToolKind::Agent, false) => t!("agents-tool-agent"),
        (ToolKind::Agent, true) => t!("agents-tool-agent-running"),
        (ToolKind::Plan, false) => t!("agents-tool-plan"),
        (ToolKind::Plan, true) => t!("agents-tool-plan-running"),
        (ToolKind::Other, _) => name,
    }
}

fn tool_icon(frame: &mut Frame<'_>, kind: ToolKind, at: (f32, f32), color: Color, clip: Rect) {
    match kind {
        ToolKind::Read => icons::open_file(frame, at, color, clip),
        ToolKind::Edit => icons::pencil(frame, at, color, clip),
        ToolKind::Run => prompt_icon(frame, at, color, clip),
        ToolKind::Search => icons::search(frame, at, 0.85, color, clip),
        ToolKind::Web => icons::external(frame, at, color, clip),
        ToolKind::Agent => icons::sparkle(frame, at, color, clip),
        ToolKind::Plan => icons::list_view(frame, at, color, clip),
        ToolKind::Other => {
            let dot = Rect::new(at.0 - 2.5, at.1 - 2.5, 5.0, 5.0);
            frame.rect_clipped(dot, 2.5, color, clip);
        }
    }
}

/// 命令提示符 `>_`，与其他工具图标一样大。
fn prompt_icon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    let strokes = [
        Stroke::Line(cx - 5.0, cy - 3.5, cx - 1.5, cy),
        Stroke::Line(cx - 1.5, cy, cx - 5.0, cy + 3.5),
        Stroke::Line(cx + 0.5, cy + 4.0, cx + 5.0, cy + 4.0),
    ];
    frame.stroke(&strokes, 1.25, color, clip);
}

/// 可展开的一行末尾的箭头，只在鼠标移上去或已展开时显示。
fn disclosure(
    frame: &mut Frame<'_>,
    x: f32,
    row: Rect,
    (hovered, open): (bool, bool),
    color: Color,
    clip: Rect,
) {
    if hovered || open {
        let direction = if open {
            Direction::Down
        } else {
            Direction::Right
        };
        let at = (x + 11.0, row.y + row.h / 2.0);
        icons::chevron(frame, at, 6.5, direction, color, clip);
    }
}

/// 增加和删除的行数写成的文字，为 0 的一项不写。
fn count_texts((added, removed): (usize, usize)) -> [Option<String>; 2] {
    [
        (added > 0).then(|| format!("+{added}")),
        (removed > 0).then(|| format!("−{removed}")),
    ]
}

/// `+12 −3`，返回末尾；没有改动的行时不显示。
fn counts(
    app: &App,
    frame: &mut Frame<'_>,
    x: f32,
    row: Rect,
    lines: (usize, usize),
    p: &Palette,
    clip: Rect,
) -> f32 {
    // 删除的颜色在部分主题里是中性灰，这里用错误色，与增加的成对。
    let inks = [p.git_added, p.error];
    let mut end = x;
    for (text, ink) in count_texts(lines).into_iter().zip(inks) {
        if let Some(text) = text {
            let from = if end > x { end + 5.0 } else { x };
            end = ui_text_small(frame, app, from, row, &text, ink, clip);
        }
    }
    end
}

/// `+12 −3` 的宽度。
fn counts_width(app: &App, frame: &mut Frame<'_>, lines: (usize, usize)) -> f32 {
    let small = Font::ui(app.fonts.ui_small);
    let widths: Vec<f32> = (count_texts(lines).iter().flatten())
        .map(|text| frame.measure(small, text))
        .collect();
    widths.iter().sum::<f32>() + 5.0 * widths.len().saturating_sub(1) as f32
}

/// 相对工作目录 `cwd` 的路径。
fn relative<'a>(path: &'a str, cwd: &str) -> &'a str {
    (path.strip_prefix(cwd))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
}

/// 连续的工具调用：一行摘要，点开后逐项列出；只有一项时直接显示这一项。
pub(super) fn draw_tools(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    clip: Rect,
    (range, key): (std::ops::Range<usize>, usize),
    paint: &Paint<'_>,
    view: &ChatView,
) {
    let p = &*paint.palette;
    let running = view
        .running_tool(&Block::Tools {
            range: range.clone(),
            key,
        })
        .filter(|&i| paint.working || view.is_running_background_item(i));
    if range.len() == 1 {
        let live = running.is_some();
        return draw_tool(app, frame, at, range.start, live, paint, view, clip);
    }

    let head = Rect::new(at.x, at.y, at.w, TOOL_H);
    let open = view.open.contains(&key);
    let hovered = button(app, head.intersect(clip), paint.target(ChatPart::Fold(key)));
    let ink = if hovered { p.text } else { p.text_muted };
    let x = if let Some(index) = running.filter(|_| !open) {
        // 正在运行时显示当前这一步。
        let steps = t!("agents-chat-steps", count = range.len());
        let small = Font::ui(app.fonts.ui_small);
        let steps_w = frame.measure(small, &steps) + 34.0;
        let room = Rect::new(head.x, head.y, (head.w - steps_w).max(0.0), head.h);
        let x = tool_text(app, frame, room, index, (true, hovered), paint, view, clip);
        ui_text_small(frame, app, x + 10.0, head, &steps, p.text_dim, clip)
    } else {
        let failed = (range.clone())
            .filter(|&i| view.tool(i).is_some_and(|t| t.2 == ToolState::Failed))
            .count();
        let note = t!("agents-chat-failed", count = failed);
        let small = Font::ui(app.fonts.ui_small);
        let note_w = if failed > 0 {
            frame.measure(small, &note) + 10.0
        } else {
            0.0
        };
        let summary = view.tools_summary(range.clone());
        let summary = truncate_text(frame, small, &summary, head.w - note_w - 20.0);
        let x = ui_text_small(frame, app, head.x, head, &summary, ink, clip);
        if failed > 0 {
            ui_text_small(frame, app, x + 10.0, head, &note, p.error, clip)
        } else {
            x
        }
    };
    disclosure(frame, x, head, (hovered, open), ink, clip);
    if !open {
        return;
    }
    let mut y = head.bottom();
    for index in range {
        let h = tool_height(view, index);
        if y + h >= clip.y && y <= clip.bottom() {
            let row = Rect::new(at.x, y, at.w, h);
            let live = running == Some(index);
            draw_tool(app, frame, row, index, live, paint, view, clip);
        }
        y += h;
    }
}

/// 一次工具调用，`at` 含展开的卡片。
#[allow(clippy::too_many_arguments)]
fn draw_tool(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    index: usize,
    running: bool,
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) {
    let p = &*paint.palette;
    let Some((name, _, state)) = view.tool(index) else {
        return;
    };
    let row = Rect::new(at.x, at.y, at.w, TOOL_H);
    let card = view.tool_card(index);
    let key = view.tool_key(index);
    let open = card.is_some() && view.open.contains(&key);
    let hovered =
        card.is_some() && button(app, row.intersect(clip), paint.target(ChatPart::Fold(key)));
    let ink = if hovered { p.text_muted } else { p.text_dim };
    tool_icon(
        frame,
        ToolKind::of(name),
        (row.x + 7.0, row.y + row.h / 2.0),
        ink,
        clip,
    );
    let small = Font::ui(app.fonts.ui_small);
    let failed = state == ToolState::Failed;
    let label = t!("agents-chat-tool-failed");
    let end = if failed {
        frame.measure(small, label) + 10.0
    } else {
        0.0
    };
    // 末尾给展开箭头留出位置。
    let text = Rect::new(row.x + 22.0, row.y, (row.w - 42.0 - end).max(0.0), row.h);
    let mut x = tool_text(
        app,
        frame,
        text,
        index,
        (running, hovered),
        paint,
        view,
        clip,
    );
    if failed {
        x = ui_text_small(frame, app, x + 10.0, row, label, p.error, clip);
    }
    disclosure(frame, x, row, (hovered, open), ink, clip);
    if let Some(card) = card.filter(|_| open) {
        let rect = Rect::new(
            at.x,
            row.bottom() + CARD_GAP.0,
            at.w,
            card_height(&card) - CARD_GAP.0 - CARD_GAP.1,
        );
        draw_card(app, frame, rect, index, &card, state, paint, view, clip);
    }
}

/// 工具调用的说法、参数和改动行数，返回文字的末尾。
#[allow(clippy::too_many_arguments)]
fn tool_text(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
    index: usize,
    (running, hovered): (bool, bool),
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) -> f32 {
    let p = &*paint.palette;
    let Some((name, detail, _)) = view.tool(index) else {
        return row.x;
    };
    let kind = ToolKind::of(name);
    let word = verb(kind, name, running);
    let own = row.intersect(clip);
    let x = if running {
        paint.shimmer(app, frame, row.x, row, word, own)
    } else {
        let ink = if hovered { p.text } else { p.text_muted };
        ui_text_small(frame, app, row.x, row, word, ink, own)
    };
    let small = Font::ui(app.fonts.ui_small);
    let files = view.tool_detail(index).map_or(&[][..], |d| &d.files);
    let lines = (files.iter()).fold((0, 0), |(a, r), f| (a + f.added, r + f.removed));
    let mut detail = relative(detail, &paint.cwd).to_owned();
    if files.len() > 1 {
        detail.push(' ');
        detail.push_str(&t!("agents-tool-more-files", count = files.len()));
    }
    let lines_w = match counts_width(app, frame, lines) {
        0.0 => 0.0,
        w => w + 8.0,
    };
    let detail = truncate_text(frame, small, &detail, row.right() - x - 6.0 - lines_w);
    if detail.is_empty() {
        return x;
    }
    let ink = if hovered { p.text_muted } else { p.text_dim };
    let x = ui_text_small(frame, app, x + 6.0, row, &detail, ink, clip);
    if lines_w > 0.0 {
        counts(app, frame, x + 8.0, row, lines, p, clip)
    } else {
        x
    }
}

/// 展开的明细：命令和输出，或改动的各行。
#[allow(clippy::too_many_arguments)]
fn draw_card(
    app: &mut App,
    frame: &mut Frame<'_>,
    card: Rect,
    index: usize,
    content: &ToolCard<'_>,
    state: ToolState,
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) {
    let (p, chrome) = (&*paint.palette, &paint.chrome);
    frame.rect_clipped(card, 10.0, chrome.wash, clip);
    draw_rounded_border(frame, card, 10.0, chrome.line, clip);
    let inner = Rect::new(card.x + 12.0, card.y, (card.w - 24.0).max(0.0), card.h);
    let mut y = card.y + CARD_PAD;
    if content.shell {
        let head = Rect::new(inner.x, card.y, inner.w, CARD_HEAD);
        let title = t!("agents-chat-shell");
        ui_text_small(frame, app, head.x, head, title, p.text_dim, clip);
        let part = ChatPart::Copy(index);
        let copy = Rect::new(card.right() - 29.0, card.y + 3.0, 24.0, 24.0);
        paint.copy_button(app, frame, copy, part, view.copied(part), clip);
        y = head.bottom();
    }
    let size = app.fonts.ui_small;
    let mono = Font::mono(size);
    let mut commands = 0;
    for &(tone, line) in &content.lines {
        let row = Rect::new(card.x, y, card.w, LINE_H);
        y += LINE_H;
        if row.bottom() < clip.y || row.y > clip.bottom() {
            continue;
        }
        let (fill, ink) = match tone {
            CardTone::Added => (Some(p.diff_added.line), p.text),
            CardTone::Removed => (Some(p.error.alpha(0.10)), p.text),
            CardTone::Command => (None, p.text),
            CardTone::Output => (None, p.text_muted),
            CardTone::Context | CardTone::Hidden(_) => (None, p.text_dim),
        };
        if let Some(fill) = fill {
            frame.rect_clipped(row.inset(1.0, 0.0), 0.0, fill, clip);
        }
        if let CardTone::Hidden(count) = tone {
            let text = t!("agents-chat-hidden-lines", count = count);
            ui_text_small(frame, app, inner.x, row, &text, ink, clip);
            continue;
        }
        let mut x = inner.x;
        if tone == CardTone::Command {
            // 命令的第一行前面是提示符，其余各行与它对齐。
            let indent = frame.measure(mono, "$ ");
            if commands == 0 {
                let at = (x, ui_baseline(app, row, size));
                frame.text(mono, at, "$", p.text_dim, clip);
            }
            commands += 1;
            x += indent;
        }
        let shown = truncate_text(frame, mono, line, inner.right() - x);
        frame.text(mono, (x, ui_baseline(app, row, size)), &shown, ink, clip);
    }
    if !content.shell {
        return;
    }
    let foot = Rect::new(inner.x, card.bottom() - CARD_FOOT, inner.w, CARD_FOOT);
    let failed = state == ToolState::Failed;
    let text = match (state, content.exit_code) {
        (ToolState::Running, _) => t!("agents-tool-run-running").to_owned(),
        (_, Some(code)) if code != 0 => t!("agents-chat-exit-code", code = code),
        (ToolState::Failed, _) => t!("agents-chat-tool-failed").to_owned(),
        _ => t!("agents-chat-exit-ok").to_owned(),
    };
    let ink = if failed { p.error } else { p.text_dim };
    let w = frame.measure(Font::ui(size), &text);
    let x = foot.right() - w;
    ui_text_small(frame, app, x, foot, &text, ink, clip);
    if state == ToolState::Done {
        let at = (x - 10.0, foot.y + foot.h / 2.0);
        icons::check(frame, at, 10.0, ink, clip);
    }
}

/// 结束的一轮的处理过程：「已处理 2m 34s」和一条细线，点击展开。
pub(super) fn draw_worked(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    (key, ms): (usize, Option<i64>),
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) {
    let p = &*paint.palette;
    let row = Rect::new(at.x, at.y, at.w, TOOL_H);
    let hovered = button(app, row.intersect(clip), paint.target(ChatPart::Fold(key)));
    let ink = if hovered { p.text } else { p.text_muted };
    let timed;
    let text = match ms {
        Some(ms) => {
            timed = t!("agents-chat-worked-for", time = duration(ms));
            timed.as_str()
        }
        None => t!("agents-chat-worked"),
    };
    let x = ui_text_small(frame, app, row.x, row, text, ink, clip);
    let direction = if view.open.contains(&key) {
        Direction::Down
    } else {
        Direction::Right
    };
    let mid = (x + 11.0, row.y + row.h / 2.0);
    icons::chevron(frame, mid, 6.5, direction, ink, clip);
    let line = Rect::new(at.x, (at.bottom() - 1.0).round(), at.w, 1.0);
    frame.rect_clipped(line, 0.0, paint.chrome.line, clip);
}

/// 改动汇总显示几个文件，以及是否有「再显示」一行。
fn shown_files(count: usize, open: bool) -> (usize, bool) {
    // 只多一个时直接显示它，不必占一行说明。
    if open || count <= FILES_SHOWN + 1 {
        (count, false)
    } else {
        (FILES_SHOWN, true)
    }
}

/// 改动汇总的高度，含下面的一排按钮。
pub(super) fn changes_height(view: &ChatView, range: std::ops::Range<usize>, key: usize) -> f32 {
    let count = view.turn_changes(range).len();
    let (shown, more) = shown_files(count, view.open.contains(&key));
    FILES_HEAD + (shown + usize::from(more)) as f32 * FILE_H + 4.0 + 6.0 + ACTION_H
}

/// 一轮改动的文件：总行数和各文件，点击打开文件。
pub(super) fn draw_changes(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    (range, key): (std::ops::Range<usize>, usize),
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) {
    let (p, chrome) = (&*paint.palette, &paint.chrome);
    let changes: Vec<TurnChange> = view.turn_changes(range);
    let card = Rect::new(at.x, at.y, at.w, at.h - 6.0 - ACTION_H);
    draw_rounded_border(frame, card, 12.0, chrome.line, clip);
    let head = Rect::new(card.x + 14.0, card.y, card.w - 28.0, FILES_HEAD);
    let title = t!("agents-chat-changed-files", count = changes.len());
    let font = Font::ui(app.fonts.ui_small).weight(FontWeight::MEDIUM);
    let baseline = ui_baseline(app, head, app.fonts.ui_small);
    let x = frame.text(font, (head.x, baseline), &title, p.text, clip);
    let total = (changes.iter()).fold((0, 0), |(a, r), c| (a + c.file.added, r + c.file.removed));
    counts(app, frame, x + 10.0, head, total, p, clip);
    let line = Rect::new(card.x, head.bottom() - 1.0, card.w, 1.0);
    frame.rect_clipped(line, 0.0, chrome.line, clip);

    let small = Font::ui(app.fonts.ui_small);
    let (shown, more) = shown_files(changes.len(), view.open.contains(&key));
    let mut y = head.bottom() + 1.0;
    for change in &changes[..shown] {
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, FILE_H);
        y += FILE_H;
        if row.bottom() < clip.y || row.y > clip.bottom() {
            continue;
        }
        let part = ChatPart::OpenChange(change.at.0, change.at.1);
        let hovered = button(app, row.intersect(clip), paint.target(part));
        if hovered {
            frame.rect_clipped(row.inset(0.0, 1.0), 8.0, chrome.wash, clip);
        }
        let path = relative(&change.file.path, &paint.cwd);
        let icon = (row.x + 10.0, row.y + row.h / 2.0);
        let x = crate::view::draw_file_icon(frame, app, icon, path, clip) + 8.0;
        let lines = (change.file.added, change.file.removed);
        let lines_x = row.right() - 10.0 - counts_width(app, frame, lines);
        // 文件名用正文色，目录弱化放在后面。
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let name = truncate_text(frame, small, name, lines_x - x - 10.0);
        let x = ui_text_small(frame, app, x, row, &name, p.text, clip);
        let dir = truncate_text(frame, small, dir, lines_x - x - 18.0);
        ui_text_small(frame, app, x + 8.0, row, &dir, p.text_dim, clip);
        counts(app, frame, lines_x, row, lines, p, clip);
    }
    if more {
        let row = Rect::new(card.x + 4.0, y, card.w - 8.0, FILE_H);
        let hovered = button(app, row.intersect(clip), paint.target(ChatPart::Fold(key)));
        if hovered {
            frame.rect_clipped(row.inset(0.0, 1.0), 8.0, chrome.wash, clip);
        }
        let ink = if hovered { p.text } else { p.text_muted };
        let text = t!("agents-chat-more-files", count = changes.len() - shown);
        let x = ui_text_small(frame, app, row.x + 10.0, row, &text, ink, clip);
        let mid = (x + 11.0, row.y + row.h / 2.0);
        icons::chevron(frame, mid, 6.5, Direction::Down, ink, clip);
    }
}

/// 可折叠的思考过程。
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_thinking(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    key: usize,
    text: &str,
    layout: Option<&CachedMdLayout>,
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) {
    let p = &*paint.palette;
    let head = Rect::new(at.x, at.y, at.w, TOOL_H);
    let open = view.open.contains(&key);
    let hovered = button(app, head.intersect(clip), paint.target(ChatPart::Fold(key)));
    let ink = if hovered { p.text } else { p.text_muted };
    let title = t!("agents-chat-thought");
    let mut x = ui_text_small(frame, app, head.x, head, title, ink, clip);
    if !open {
        let preview = (text.lines().map(str::trim))
            .find(|l| !l.is_empty())
            .unwrap_or_default();
        // 摘要常带加粗标记，预览只要文字。
        let preview = preview.trim_matches('*');
        let small = Font::ui(app.fonts.ui_small);
        let shown = truncate_text(frame, small, preview, head.right() - x - 28.0);
        if !shown.is_empty() {
            x = ui_text_small(frame, app, x + 6.0, head, &shown, p.text_dim, clip);
        }
    }
    disclosure(frame, x, head, (hovered, open), ink, clip);
    if let Some(layout) = layout.filter(|_| open) {
        frame.with_opacity(0.7, |frame| {
            draw_layout(app, frame, (at.x, head.bottom() + 2.0), layout, clip);
        });
    }
}
