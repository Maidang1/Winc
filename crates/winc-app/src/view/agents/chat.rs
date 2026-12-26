//! 会话的聊天视图：消息列表、等待处理的提示和输入框。
//!
//! 正文、代码块、工具调用和输入框的左右边缘对齐在同一栏里。颜色取自工作台外壳的中性色，强调色只
//! 用于发送按钮和链接。

mod composer;

use std::sync::Arc;

use cpui_render::{Color, Font, FontWeight, Frame, Rect, Stroke};
use winc_agent::State;
use winc_agent::transcript::{ChatItem, ToolState};
use winc_i18n::t;
use winc_layout::scrollbar_thumb;
use winc_theme::*;

use super::shell::WorkbenchChrome;
use super::sidebar::{draw_soft_spinner, spinner_rect};
use super::{draw_rounded_border, truncate_text};
use crate::app::agents::AgentTarget;
use crate::app::agents::chat::{Block, ChatPart, ChatView, Phase, ToolKind, blocks, last_of_turn};
use crate::app::{App, Hover};
use crate::icons::{self, Direction};
use crate::view::markdown_layout::{CODE_HEADER, Look, draw_layout, layout_document, layout_plain};
use crate::view::{
    CachedMdLayout, ScrollArea, center, fade_along, ui_baseline, ui_text, ui_text_small,
};

/// 正文一栏的最大宽度（逻辑像素）。
const COLUMN: f32 = 760.0;
/// 正文离两侧的最小距离（逻辑像素）。
const SIDE: f32 = 24.0;
/// 用户消息气泡的内边距（逻辑像素）。
const BUBBLE: (f32, f32) = (14.0, 9.0);
/// 用户的消息超过几行时折叠，以及折叠后显示几行。
const FOLD_LINES: (f32, f32) = (12.0, 8.0);
/// 工具调用一行的高度（逻辑像素）。
const TOOL_H: f32 = 26.0;
/// 回复下方一排按钮、气泡下方说明的高度（逻辑像素）。
const ACTION_H: f32 = 28.0;
/// 列表上下边缘渐隐的高度（逻辑像素）。
const FADE: f32 = 18.0;

/// 绘制时处处要用的内容。
struct Paint<'a> {
    address: &'a str,
    /// agent 的名称和内置图标。
    name: &'static str,
    icon: Option<&'static str>,
    palette: Arc<Palette>,
    chrome: WorkbenchChrome,
    /// 工作目录，工具参数里的路径相对它显示。
    cwd: String,
    working: bool,
}

/// 绘制当前标签的聊天视图；当前标签没有显示成对话时返回 `false`。
pub(in crate::view) fn draw(app: &mut App, frame: &mut Frame<'_>) -> bool {
    let id = app.editor.active().map(|doc| doc.id);
    let Some(address) = id.and_then(|id| app.chat_address(id)) else {
        return false;
    };
    let (cwd, working, icon) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        hub.registry()
            .get(&address)
            .map_or_else(Default::default, |t| {
                let cwd = t.foreground.as_ref().map_or(&t.cwd, |f| &f.cwd);
                let cwd = cwd.to_string_lossy().into_owned();
                let icon = winc_agent::describe::icon_kind(t);
                (cwd, t.state() == State::Working, icon)
            })
    };
    let paint = Paint {
        address: &address,
        name: app.chat_agent_label(&address),
        icon,
        chrome: WorkbenchChrome::of(&app.palette),
        palette: Arc::clone(&app.palette),
        cwd,
        working,
    };
    // 取出来绘制，画完放回：绘制时还要读 `app` 的其他部分。
    let mut view = app.agents.chat.views.remove(&address).unwrap_or_default();
    let area = app.layout.editor;
    frame.surface(area, paint.palette.editor_bg);
    let width = (area.w - SIDE * 2.0).clamp(0.0, COLUMN).floor();
    let column = Rect::new(
        (area.x + (area.w - width) / 2.0).round(),
        area.y,
        width,
        area.h,
    );
    if width > 60.0 && area.h > 120.0 {
        let top = composer::draw_composer(app, frame, column, &paint, &mut view);
        let list = Rect::new(area.x, area.y, area.w, (top - 4.0 - area.y).max(0.0));
        draw_list(app, frame, list, column, &paint, &mut view);
        composer::draw_popup(app, frame, column, &paint, &view);
    }
    app.agents.chat.views.insert(address, view);
    true
}

/// 登记可点击的位置，返回鼠标是否在上面。局部重画时上一帧登记的仍然有效，不重复登记。
fn button(app: &mut App, rect: Rect, target: AgentTarget) -> bool {
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if !app.frame.incremental.partial && rect.w > 0.0 && rect.h > 0.0 {
        app.hits.agents.push((rect, target));
    }
    hovered
}

impl Paint<'_> {
    fn target(&self, part: ChatPart) -> AgentTarget {
        AgentTarget::Chat {
            address: self.address.to_owned(),
            part,
        }
    }

    /// 24×24 的图标按钮；刚点过「复制」时显示对勾。
    fn copy_button(
        &self,
        app: &mut App,
        frame: &mut Frame<'_>,
        at: Rect,
        part: ChatPart,
        copied: bool,
        clip: Rect,
    ) {
        let hovered = button(app, at.intersect(clip), self.target(part));
        if hovered {
            frame.rect_clipped(at, 6.0, self.chrome.wash2, clip);
        }
        let p = &*self.palette;
        if copied {
            icons::check(frame, center(at), 12.0, super::AgentColors::of(p).ok, clip);
        } else {
            let color = if hovered { p.text } else { p.text_dim };
            icons::copy(frame, center(at), color, clip);
        }
    }

    /// 转动的图标，之后只重画这一小块。
    fn spinner(&self, app: &App, frame: &mut Frame<'_>, at: (f32, f32), clip: Rect) {
        app.note_agent_spinner(spinner_rect(at), clip);
        let turn = if cfg!(test) || !app.animations_on() {
            0.0
        } else {
            icons::spin_turn()
        };
        draw_soft_spinner(frame, self.chrome.dot, at, turn, clip);
    }
}

/// 浮在内容之上的卡片：投影、底色和细边。
fn raised(
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    card: Rect,
    radius: f32,
    border: Color,
    clip: Rect,
) {
    let p = &*paint.palette;
    let covered = frame.covered(card, radius);
    let shadow = paint.chrome.card_shadow;
    let shadow = shadow.alpha(shadow.a * 0.6);
    frame.shadow(card, radius, 14.0, 3.0, shadow, Some(covered));
    frame.rect_clipped(card, radius, p.editor_bg, clip);
    if p.dark {
        frame.rect_clipped(card, radius, paint.chrome.wash, clip);
    }
    draw_rounded_border(frame, card, radius, border, clip);
}

/// 绘制输入框上方的提示：等用户确认，或发送失败的原因。返回最上沿。
fn draw_notice(
    app: &mut App,
    frame: &mut Frame<'_>,
    card: Rect,
    blocked: bool,
    paint: &Paint<'_>,
    view: &ChatView,
) -> f32 {
    let (p, chrome) = (&*paint.palette, &paint.chrome);
    let (title, detail) = if blocked {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let status = hub
            .registry()
            .get(paint.address)
            .and_then(|t| t.status.as_ref());
        let msg = status.and_then(|s| s.msg.as_deref()).unwrap_or_default();
        let msg = msg.trim().lines().next().unwrap_or_default().to_owned();
        (t!("agents-chat-waiting", name = paint.name), msg)
    } else if view.saving_images > 0 {
        (t!("agents-chat-saving-images").to_owned(), String::new())
    } else if let Some(note) = &view.note {
        (note.clone(), String::new())
    } else {
        return card.y;
    };
    let bar = Rect::new(card.x, card.y - 50.0, card.w, 42.0);
    let clip = app.layout.editor;
    let (fill, edge, dot) = if blocked {
        (chrome.need_bg, chrome.need_dot.alpha(0.35), chrome.need_dot)
    } else {
        (p.error.alpha(0.08), p.error.alpha(0.25), p.error)
    };
    frame.rect_clipped(bar, 12.0, fill, clip);
    draw_rounded_border(frame, bar, 12.0, edge, clip);
    let mark = Rect::new(bar.x + 14.0, bar.y + bar.h / 2.0 - 3.5, 7.0, 7.0);
    frame.rect_clipped(mark, 3.5, dot, bar);

    let label = t!("agents-chat-open-terminal");
    let small = Font::ui(app.fonts.ui_small);
    let w = frame.measure(small, label).ceil() + 24.0;
    let open = Rect::new(bar.right() - w - 8.0, bar.y + 8.0, w, bar.h - 16.0);
    let target = AgentTarget::SessionView {
        address: paint.address.to_owned(),
        chat: false,
    };
    let hovered = button(app, open, target);
    frame.rect_clipped(open, 7.0, p.editor_bg, bar);
    if hovered {
        frame.rect_clipped(open, 7.0, chrome.wash2, bar);
    }
    draw_rounded_border(frame, open, 7.0, chrome.line, bar);
    ui_text_small(frame, app, open.x + 12.0, open, label, p.text, bar);

    let x = mark.right() + 10.0;
    let clip = Rect::new(x, bar.y, (open.x - 12.0 - x).max(0.0), bar.h);
    let font = Font::ui(app.fonts.ui).weight(FontWeight::MEDIUM);
    let title = truncate_text(frame, font, &title, clip.w);
    let baseline = ui_baseline(app, bar, app.fonts.ui);
    let x = frame.text(font, (x, baseline), &title, p.text, clip);
    if !detail.is_empty() {
        let detail = truncate_text(frame, small, &detail, clip.right() - x - 10.0);
        ui_text_small(frame, app, x + 10.0, bar, &detail, p.text_muted, clip);
    }
    bar.y
}

/// 向上（`up`）或向下的箭头。
fn arrow(frame: &mut Frame<'_>, (cx, cy): (f32, f32), up: bool, color: Color, clip: Rect) {
    let s = if up { -1.0 } else { 1.0 };
    let tip = cy + 5.0 * s;
    let strokes = [
        Stroke::Line(cx, cy - 5.0 * s, cx, tip),
        Stroke::Line(cx - 4.0, tip - 4.0 * s, cx, tip),
        Stroke::Line(cx, tip, cx + 4.0, tip - 4.0 * s),
    ];
    frame.stroke(&strokes, 1.6, color, clip);
}

/// 绘制消息列表。
fn draw_list(
    app: &mut App,
    frame: &mut Frame<'_>,
    list: Rect,
    column: Rect,
    paint: &Paint<'_>,
    view: &mut ChatView,
) {
    if list.h <= 0.0 {
        return;
    }
    let p = &*paint.palette;
    view.list = list;
    if view.rows.is_empty() && view.outgoing.is_empty() {
        view.content_h = 0.0;
        draw_empty(app, frame, list, column.w, paint, view.phase);
        return;
    }

    // 先得出每块的高度，再按滚动位置只画看得见的。
    let all = blocks(&view.rows);
    let mut places = Vec::with_capacity(all.len());
    let mut y = 20.0 + if view.truncated { 32.0 } else { 0.0 };
    let mut before = None;
    for (at, block) in all.iter().enumerate() {
        y += gap(view, before, block);
        let h = block_height(app, frame, column.w, (&all, at), paint, view);
        places.push((y, h));
        y += h;
        before = Some(block);
    }
    let room = bubble_room(column.w);
    let outgoing: Vec<_> = (view.outgoing.iter())
        .map(|out| {
            let shown = match (out.text.is_empty(), out.attachment_names.is_empty()) {
                (true, false) => out
                    .attachment_names
                    .iter()
                    .map(|n| format!("[{n}]"))
                    .collect::<Vec<_>>()
                    .join(" "),
                (false, false) => {
                    let tags = out
                        .attachment_names
                        .iter()
                        .map(|n| format!("[{n}]"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!("{tags}\n{}", out.text)
                }
                _ => out.text.clone(),
            };
            (
                layout_plain(app, frame, room, &shown),
                out.caption(paint.name),
            )
        })
        .collect();
    let sending = y;
    for (layout, _) in &outgoing {
        y += 24.0 + layout.height + BUBBLE.1 * 2.0 + 20.0;
    }
    // 最后一块已经在转圈时不再重复。
    let status = y + 12.0;
    let running = all.last().is_some_and(|b| view.running_tool(b).is_some());
    let thinking = paint.working && (!running || !outgoing.is_empty());
    if thinking {
        y = status + TOOL_H;
    }
    view.content_h = y + 24.0;
    let max = (view.content_h - list.h).max(0.0);
    view.scroll = if view.stick {
        max
    } else {
        view.scroll.clamp(0.0, max)
    };
    // 收起内容后到了底部，重新跟随最新内容。
    view.stick |= view.scroll >= max - 1.0;

    let origin = (list.y - view.scroll).round();
    frame.within(list, |frame| {
        if view.truncated {
            let row = Rect::new(column.x, origin + 18.0, column.w, 20.0);
            divider(app, frame, row, t!("agents-chat-truncated"), paint, list);
        }
        for (at, &(top, h)) in places.iter().enumerate() {
            if origin + top + h < list.y || origin + top > list.bottom() {
                continue;
            }
            let rect = Rect::new(column.x, origin + top, column.w, h);
            draw_block(app, frame, rect, list, (&all, at), paint, view);
        }
        let mut top = origin + sending;
        for (layout, caption) in &outgoing {
            top += 24.0;
            let h = layout.height + BUBBLE.1 * 2.0;
            let row = Rect::new(column.x, top, column.w, h);
            frame.with_opacity(0.6, |frame| {
                draw_bubble(app, frame, row, layout, paint, list)
            });
            let w = frame.measure(Font::ui(app.fonts.ui_small), caption);
            let note = Rect::new(column.x, top + h, column.w, 20.0);
            ui_text_small(
                frame,
                app,
                note.right() - w - 4.0,
                note,
                caption,
                p.text_dim,
                list,
            );
            top += h + 20.0;
        }
        if thinking {
            let row = Rect::new(column.x, origin + status, column.w, TOOL_H);
            paint.spinner(app, frame, (row.x + 8.0, row.y + row.h / 2.0), list);
            let text = t!("agents-chat-working");
            ui_text_small(frame, app, row.x + 24.0, row, text, p.text_muted, list);
        }
    });

    // 滚到中间时上下边缘渐隐，内容不会齐刷刷地截断。
    let wallpaper = app.has_wallpaper();
    if view.scroll > 0.5 {
        let edge = Rect::new(column.x - SIDE / 2.0, list.y, column.w + SIDE, FADE);
        fade_along(wallpaper, frame, edge, p.editor_bg, 180.0);
    }
    if view.scroll < max - 0.5 {
        let y = list.bottom() - FADE;
        let edge = Rect::new(column.x - SIDE / 2.0, y, column.w + SIDE, FADE);
        fade_along(wallpaper, frame, edge, p.editor_bg, 0.0);
    }
    if !view.stick && max - view.scroll > 60.0 {
        let at = Rect::new(
            column.x + (column.w - 32.0) / 2.0,
            list.bottom() - 44.0,
            32.0,
            32.0,
        );
        let hovered = button(app, at, paint.target(ChatPart::Latest));
        raised(frame, paint, at, 16.0, paint.chrome.line, list);
        if hovered {
            frame.rect_clipped(at, 16.0, paint.chrome.wash, list);
        }
        let color = if hovered { p.text } else { p.text_muted };
        arrow(frame, center(at), false, color, list);
    }
    if let Some(thumb) = scrollbar_thumb(list, view.scroll, view.content_h) {
        let look = app.scrollbar_look(ScrollArea::AgentChat, 0, view.scroll, Some(list));
        crate::view::draw_thumb(frame, p, thumb, look);
    }
}

/// 没有消息时居中显示的说明。
fn draw_empty(
    app: &App,
    frame: &mut Frame<'_>,
    list: Rect,
    width: f32,
    paint: &Paint<'_>,
    phase: Phase,
) {
    let p = &*paint.palette;
    let (title, text) = match phase {
        Phase::Loading => (t!("agents-chat-loading"), String::new()),
        Phase::NoSession => (
            t!("agents-chat-no-session"),
            t!("agents-chat-no-session-hint", name = paint.name),
        ),
        Phase::Unsure => (
            t!("agents-chat-unsure"),
            t!("agents-chat-unsure-hint", name = paint.name),
        ),
        Phase::Empty | Phase::Ready => (
            t!("agents-chat-empty"),
            t!("agents-chat-empty-hint", name = paint.name),
        ),
    };
    let body = Font::ui(app.fonts.ui);
    let lines = winc_layout::wrap_text(&text, width.min(420.0), |s| frame.measure(body, s));
    let h = 36.0 + 16.0 + 26.0 + lines.len() as f32 * 21.0;
    let mut y = (list.y + (list.h - h) * 0.45).round();
    let mid = list.x + list.w / 2.0;
    let icon = Rect::new((mid - 18.0).round(), y, 36.0, 36.0);
    super::draw_icon(
        frame,
        paint.icon,
        icon,
        app.metrics.scale,
        p.text_muted,
        list,
    );
    y += 52.0;
    let size = app.fonts.ui + 3.0;
    let font = Font::ui(size).weight(FontWeight::SEMIBOLD);
    let row = Rect::new(list.x, y, list.w, 26.0);
    let x = mid - frame.measure(font, title) / 2.0;
    frame.text(font, (x, ui_baseline(app, row, size)), title, p.text, list);
    y += 28.0;
    for line in lines {
        let row = Rect::new(list.x, y, list.w, 21.0);
        let x = mid - frame.measure(body, line) / 2.0;
        ui_text(frame, app, x, row, line, p.text_muted, list);
        y += 21.0;
    }
}

/// 一块与上一块之间的距离：新的一轮离得远，同一轮里离得近。
fn gap(view: &ChatView, before: Option<&Block>, block: &Block) -> f32 {
    let user =
        |b: &Block| matches!(b, Block::Row(i) if matches!(&*view.rows[*i].item, ChatItem::User(_)));
    match before {
        None => 0.0,
        Some(_) if user(block) => 24.0,
        Some(before) if user(before) => 18.0,
        // 展开的明细与下面的正文隔开。
        Some(Block::Tools { key, .. }) if view.open.contains(key) => 16.0,
        Some(_) => 12.0,
    }
}

/// 气泡里文字的最大宽度。
fn bubble_room(column: f32) -> f32 {
    (column * 0.8 - BUBBLE.0 * 2.0).max(24.0)
}

/// 消息第 `index` 行的键：内容不变时地址不变。
fn row_key(view: &ChatView, index: usize) -> usize {
    Arc::as_ptr(&view.rows[index].item) as usize
}

/// 折叠的用户消息中文字的高度；不折叠时为 `None`。
fn folded_height(view: &ChatView, index: usize, layout: &CachedMdLayout) -> Option<f32> {
    let line = Look::Chat.line();
    (layout.height > line * FOLD_LINES.0).then(|| {
        if view.open.contains(&row_key(view, index)) {
            layout.height
        } else {
            line * FOLD_LINES.1
        }
    })
}

/// 返回一块的高度，需要排版的内容按宽度缓存。
fn block_height(
    app: &App,
    frame: &mut Frame<'_>,
    width: f32,
    (all, at): (&[Block], usize),
    paint: &Paint<'_>,
    view: &mut ChatView,
) -> f32 {
    let index = match &all[at] {
        Block::Tools { range, key } => {
            let rows = if range.len() > 1 && view.open.contains(key) {
                range.len() + 1
            } else {
                1
            };
            return rows as f32 * TOOL_H;
        }
        Block::Row(index) => *index,
    };
    let row = view.rows[index].clone();
    let room = match &*row.item {
        ChatItem::User(_) => bubble_room(width),
        ChatItem::Assistant(_) => width,
        ChatItem::Thinking(_) => (width - 20.0).max(24.0),
        _ => return TOOL_H,
    };
    let key = row_key(view, index);
    if !(view.layouts.get(&key)).is_some_and(|l| l.fits(room, app.fonts.ui)) {
        let layout = match (&*row.item, &row.doc) {
            (_, Some(doc)) => layout_document(app, frame, room, doc, Look::Chat),
            (ChatItem::User(text) | ChatItem::Assistant(text) | ChatItem::Thinking(text), None) => {
                layout_plain(app, frame, room, text)
            }
            _ => return TOOL_H,
        };
        view.layouts.insert(key, layout);
    }
    let layout = &view.layouts[&key];
    if matches!(&*row.item, ChatItem::Thinking(_)) {
        return if view.open.contains(&key) {
            TOOL_H + layout.height + 6.0
        } else {
            TOOL_H
        };
    }
    if matches!(&*row.item, ChatItem::User(_)) {
        let text = folded_height(view, index, layout).map_or(layout.height, |h| h + ACTION_H);
        text + BUBBLE.1 * 2.0
    } else if last_of_turn(&view.rows, all, at, paint.working) {
        layout.height + 6.0 + ACTION_H
    } else {
        layout.height
    }
}

/// 绘制一块。
fn draw_block(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    list: Rect,
    (all, block): (&[Block], usize),
    paint: &Paint<'_>,
    view: &ChatView,
) {
    let index = match &all[block] {
        Block::Tools { range, key } => {
            return draw_tools(app, frame, at, list, (range.clone(), *key), paint, view);
        }
        Block::Row(index) => *index,
    };
    let p = &*paint.palette;
    let layout = view.layouts.get(&row_key(view, index));
    match (&*view.rows[index].item, layout) {
        (ChatItem::User(_), Some(layout)) => {
            draw_bubble(app, frame, at, layout, paint, list);
            if folded_height(view, index, layout).is_none() {
                return;
            }
            let key = row_key(view, index);
            let label = if view.open.contains(&key) {
                t!("agents-chat-less")
            } else {
                t!("agents-chat-more")
            };
            let x = at.right() - layout.width - BUBBLE.0;
            let row = Rect::new(x, at.bottom() - BUBBLE.1 - 22.0, layout.width, 22.0);
            let hovered = button(app, row.intersect(list), paint.target(ChatPart::Fold(key)));
            let color = if hovered { p.text } else { p.text_muted };
            ui_text_small(frame, app, x, row, label, color, list);
        }
        (ChatItem::Assistant(_), Some(layout)) => {
            draw_layout(app, frame, (at.x, at.y), layout, list);
            for (n, (header, _)) in layout.codes.iter().enumerate() {
                let header = Rect::new(at.x + header.x, at.y + header.y, header.w, CODE_HEADER);
                if header.bottom() < list.y || header.y > list.bottom() {
                    continue;
                }
                let part = ChatPart::CopyCode(index, n);
                let copy = Rect::new(header.right() - 29.0, header.y + 3.0, 24.0, 24.0);
                paint.copy_button(app, frame, copy, part, view.copied(part), list);
            }
            if last_of_turn(&view.rows, all, block, paint.working) {
                // 图标的左边与正文对齐。
                let copy = Rect::new(at.x - 6.0, at.y + layout.height + 6.0, 24.0, 24.0);
                let part = ChatPart::Copy(index);
                paint.copy_button(app, frame, copy, part, view.copied(part), list);
            }
        }
        (ChatItem::Interrupted, _) => {
            divider(app, frame, at, t!("agents-chat-interrupted"), paint, list);
        }
        (ChatItem::Compacted, _) => {
            compacted_pill(app, frame, at, t!("agents-chat-compacted"), paint, list);
        }
        (ChatItem::Thinking(text), layout) => {
            draw_thinking(
                app,
                frame,
                at,
                row_key(view, index),
                text,
                layout,
                paint,
                view,
                list,
            );
        }
        (ChatItem::Error(text), _) => {
            let small = Font::ui(app.fonts.ui_small);
            let text = truncate_text(frame, small, text, at.w);
            ui_text_small(frame, app, at.x, at, &text, paint.palette.error, list);
        }
        _ => {}
    }
}

/// 用户的消息：靠右的气泡，`at` 的高度就是气泡的高度。
fn draw_bubble(
    app: &App,
    frame: &mut Frame<'_>,
    at: Rect,
    layout: &CachedMdLayout,
    paint: &Paint<'_>,
    clip: Rect,
) {
    let w = layout.width + BUBBLE.0 * 2.0;
    let bubble = Rect::new(at.right() - w, at.y, w, at.h);
    frame.rect_clipped(bubble, 14.0, paint.chrome.wash2, clip);
    // 折叠时只露出前几行，给下面的「展开」留出位置。
    let hidden = layout.height + BUBBLE.1 * 2.0 - at.h;
    let text_h = if hidden > 0.0 {
        at.h - BUBBLE.1 * 2.0 - ACTION_H
    } else {
        layout.height
    };
    let text = Rect::new(bubble.x, bubble.y, w, BUBBLE.1 + text_h);
    frame.within(text.intersect(clip), |frame| {
        let origin = (bubble.x + BUBBLE.0, bubble.y + BUBBLE.1);
        draw_layout(app, frame, origin, layout, text.intersect(clip));
    });
}

/// 工具名的说法和图标。
fn verb(kind: ToolKind, name: &str) -> &str {
    match kind {
        ToolKind::Read => t!("agents-tool-read"),
        ToolKind::Edit => t!("agents-tool-edit"),
        ToolKind::Run => t!("agents-tool-run"),
        ToolKind::Search => t!("agents-tool-search"),
        ToolKind::Web => t!("agents-tool-web"),
        ToolKind::Agent => t!("agents-tool-agent"),
        ToolKind::Plan => t!("agents-tool-plan"),
        ToolKind::Other => name,
    }
}

fn tool_icon(frame: &mut Frame<'_>, kind: ToolKind, at: (f32, f32), color: Color, clip: Rect) {
    match kind {
        ToolKind::Read => icons::open_file(frame, at, color, clip),
        ToolKind::Edit => icons::compare(frame, at, color, clip),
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

/// 连续的工具调用：一行摘要，点开后逐项列出；只有一项时直接显示这一项。
fn draw_tools(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    clip: Rect,
    (range, key): (std::ops::Range<usize>, usize),
    paint: &Paint<'_>,
    view: &ChatView,
) {
    let p = &*paint.palette;
    let head = Rect::new(at.x, at.y, at.w, TOOL_H);
    let running = view.running_tool(&Block::Tools {
        range: range.clone(),
        key,
    });
    let running = running.filter(|_| paint.working);
    if range.len() == 1 {
        return draw_tool(
            app,
            frame,
            head,
            range.start,
            running.is_some(),
            paint,
            view,
            clip,
        );
    }

    let open = view.open.contains(&key);
    let hovered = button(app, head.intersect(clip), paint.target(ChatPart::Fold(key)));
    let mid = head.y + head.h / 2.0;
    let mark = (head.x + 8.0, mid);
    let ink = if hovered { p.text } else { p.text_muted };
    let direction = if open {
        Direction::Down
    } else {
        Direction::Right
    };
    let mut x = head.x + 24.0;
    if let Some(index) = running.filter(|_| !open) {
        // 正在运行时显示当前这一步。
        paint.spinner(app, frame, mark, clip);
        let steps = t!("agents-chat-steps", count = range.len());
        let small = Font::ui(app.fonts.ui_small);
        let steps_w = frame.measure(small, &steps) + 26.0;
        let room = Rect::new(x, head.y, (head.right() - steps_w - x).max(0.0), head.h);
        x = tool_text(app, frame, room, index, paint, view, clip);
        x = ui_text_small(frame, app, x + 10.0, head, &steps, p.text_dim, clip);
    } else {
        icons::chevron(frame, mark, 7.0, direction, ink, clip);
        let failed = (range.clone())
            .filter(|&i| view.tool(i).is_some_and(|t| t.2 == ToolState::Failed))
            .count();
        x = ui_text_small(
            frame,
            app,
            x,
            head,
            &view.tools_summary(range.clone()),
            ink,
            clip,
        );
        if failed > 0 {
            let text = t!("agents-chat-failed", count = failed);
            x = ui_text_small(frame, app, x + 10.0, head, &text, p.error, clip);
        }
    }
    if hovered && running.is_some() && !open {
        icons::chevron(frame, (x + 12.0, mid), 7.0, direction, ink, clip);
    }
    if !open {
        return;
    }
    let rail = Rect::new(head.x + 7.5, head.bottom() + 1.0, 1.0, at.h - TOOL_H - 2.0);
    frame.rect_clipped(rail, 0.0, paint.chrome.line, clip);
    for (n, index) in range.enumerate() {
        let y = head.bottom() + n as f32 * TOOL_H;
        if y + TOOL_H < clip.y || y > clip.bottom() {
            continue;
        }
        let row = Rect::new(at.x + 20.0, y, at.w - 20.0, TOOL_H);
        draw_tool(
            app,
            frame,
            row,
            index,
            running == Some(index),
            paint,
            view,
            clip,
        );
    }
}

/// 一次工具调用。
#[allow(clippy::too_many_arguments)]
fn draw_tool(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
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
    let mark = (row.x + 8.0, row.y + row.h / 2.0);
    let failed = state == ToolState::Failed;
    if running {
        paint.spinner(app, frame, mark, clip);
    } else {
        tool_icon(frame, ToolKind::of(name), mark, p.text_dim, clip);
    }
    let small = Font::ui(app.fonts.ui_small);
    let label = t!("agents-chat-tool-failed");
    let end = if failed {
        frame.measure(small, label) + 10.0
    } else {
        0.0
    };
    let text = Rect::new(row.x + 24.0, row.y, (row.w - 24.0 - end).max(0.0), row.h);
    let x = tool_text(app, frame, text, index, paint, view, clip);
    if failed {
        ui_text_small(frame, app, x + 10.0, row, label, p.error, clip);
    }
}

/// 工具调用的说法和参数，返回文字的末尾。
fn tool_text(
    app: &App,
    frame: &mut Frame<'_>,
    row: Rect,
    index: usize,
    paint: &Paint<'_>,
    view: &ChatView,
    clip: Rect,
) -> f32 {
    let p = &*paint.palette;
    let Some((name, detail, _)) = view.tool(index) else {
        return row.x;
    };
    let small = Font::ui(app.fonts.ui_small);
    let word = verb(ToolKind::of(name), name);
    let x = ui_text_small(
        frame,
        app,
        row.x,
        row,
        word,
        p.text_muted,
        row.intersect(clip),
    );
    let detail = (detail.strip_prefix(paint.cwd.as_str()))
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(detail);
    let detail = truncate_text(frame, small, detail, row.right() - x - 8.0);
    if detail.is_empty() {
        return x;
    }
    ui_text_small(frame, app, x + 8.0, row, &detail, p.text_dim, clip)
}

/// 居中的说明，两边各一条细线。
fn divider(app: &App, frame: &mut Frame<'_>, row: Rect, text: &str, paint: &Paint<'_>, clip: Rect) {
    let w = frame.measure(Font::ui(app.fonts.ui_small), text);
    let x = row.x + (row.w - w) / 2.0;
    let y = (row.y + row.h / 2.0).round();
    let side = x - 14.0 - row.x;
    if side > 0.0 {
        for left in [row.x, x + w + 14.0] {
            frame.rect_clipped(Rect::new(left, y, side, 1.0), 0.0, paint.chrome.line, clip);
        }
    }
    ui_text_small(frame, app, x, row, text, paint.palette.text_dim, clip);
}

/// 压缩上下文提示：Alma 风格的圆角细边胶囊。
fn compacted_pill(
    app: &App,
    frame: &mut Frame<'_>,
    at: Rect,
    text: &str,
    paint: &Paint<'_>,
    clip: Rect,
) {
    let small = Font::ui(app.fonts.ui_small);
    let w = frame.measure(small, text).ceil() + 36.0;
    let pill = Rect::new(at.x, at.y + (at.h - 26.0) / 2.0, w.min(at.w), 26.0);
    frame.rect_clipped(pill, 8.0, paint.chrome.wash, clip);
    draw_rounded_border(frame, pill, 8.0, paint.chrome.line, clip);
    icons::layers(
        frame,
        (pill.x + 14.0, pill.y + pill.h / 2.0),
        paint.palette.text_dim,
        clip,
    );
    let shown = truncate_text(frame, small, text, (pill.w - 34.0).max(0.0));
    ui_text_small(
        frame,
        app,
        pill.x + 26.0,
        pill,
        &shown,
        paint.palette.text_muted,
        clip,
    );
}

/// 可折叠的思考过程块。
#[allow(clippy::too_many_arguments)]
fn draw_thinking(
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
    let dir = if open {
        Direction::Down
    } else {
        Direction::Right
    };
    let ink = if hovered { p.text } else { p.text_muted };
    icons::chevron(
        frame,
        (head.x + 8.0, head.y + head.h / 2.0),
        7.0,
        dir,
        ink,
        clip,
    );
    let x = ui_text_small(
        frame,
        app,
        head.x + 24.0,
        head,
        t!("agents-chat-thought"),
        ink,
        clip,
    );
    if !open {
        let preview = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if !preview.is_empty() {
            let small = Font::ui(app.fonts.ui_small);
            let shown = truncate_text(frame, small, preview, (head.right() - x - 10.0).max(0.0));
            ui_text_small(frame, app, x + 10.0, head, &shown, p.text_dim, clip);
        }
        return;
    }
    let Some(layout) = layout else {
        return;
    };
    let rail = Rect::new(
        head.x + 7.5,
        head.bottom() + 1.0,
        1.0,
        (at.h - TOOL_H - 4.0).max(0.0),
    );
    frame.rect_clipped(rail, 0.0, paint.chrome.line, clip);
    frame.with_opacity(0.75, |frame| {
        draw_layout(app, frame, (at.x + 20.0, head.bottom() + 2.0), layout, clip);
    });
}
