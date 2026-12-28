//! 会话的聊天视图：消息列表、等待处理的提示和输入框。
//!
//! 细节参照 Codex：处理过程平铺成弱化的文字，一轮结束后收成一行；操作按钮在鼠标移上去时显示。
//! 正文、代码块、工具调用和输入框的左右边缘对齐在同一栏里。颜色取自工作台外壳的中性色，强调色只
//! 用于链接和引用。

mod children;
mod composer;
mod find;
mod media;
mod permissions;
mod picker;
mod rewind;
mod schedule;
mod steps;
mod tasks;

use std::sync::Arc;

use cpui_render::{Color, Font, FontWeight, Frame, Rect, Stroke};
use winc_agent::State;
use winc_agent::transcript::{ChatItem, ToolState};
use winc_i18n::t;
use winc_layout::scrollbar_thumb;
use winc_theme::*;

use super::shell::WorkbenchChrome;
use super::{draw_rounded_border, truncate_text};
use crate::app::agents::AgentTarget;
use crate::app::agents::chat::cite::{CiteRole, PaintedRow, split_user_cites};
use crate::app::agents::chat::turns::duration;
use crate::app::agents::chat::{Block, ChatPart, ChatView, Phase, ToolKind, blocks, last_of_turn};
use crate::app::{App, Hover};
use crate::icons::{self, Direction};
use crate::view::markdown_layout::{
    CODE_HEADER, Look, draw_layout, draw_layout_highlighted, layout_document, layout_plain,
};
use crate::view::{
    CachedMdLayout, ScrollArea, center, fade_along, ui_baseline, ui_text, ui_text_small,
};

/// 消息、任务和输入框共用面板的全部可用宽度，两边与底部留白一致。
const SIDE: f32 = 16.0;
/// 用户消息气泡的内边距（逻辑像素）。
const BUBBLE: (f32, f32) = (16.0, 9.0);
/// 用户消息气泡的圆角。
const BUBBLE_RADIUS: f32 = 18.0;
/// 用户消息气泡最多占一栏宽度的多少。
const BUBBLE_SHARE: f32 = 0.77;
/// 用户的消息超过几行时折叠，以及折叠后显示几行。
const FOLD_LINES: (f32, f32) = (12.0, 8.0);
/// 用户气泡内每张引用卡片的高度与间距（逻辑像素）。
const CITE_CARD_H: f32 = 26.0;
const CITE_CARD_GAP: f32 = 5.0;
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
    let width = (area.w - SIDE * 2.0).max(0.0);
    let column = Rect::new(area.x + SIDE, area.y, width, area.h);
    if width > 60.0 && area.h > 120.0 {
        let top = composer::draw_composer(app, frame, column, &paint, &mut view);
        let top = media::draw_editor(app, frame, column, &paint, &mut view, top);
        let top = schedule::draw(app, frame, &paint, &view, column, top);
        let top = if view.media.annotating() {
            top
        } else {
            children::draw(app, frame, &paint, &mut view.children, column, top)
        };
        let top = tasks::draw(app, frame, &paint, &mut view.tasks, column, top);
        let start = if let Some(f) = &mut view.find {
            find::draw(app, frame, &paint, f, area);
            area.y + 40.
        } else {
            area.y
        };
        let list = Rect::new(area.x, start, area.w, (top - 4.0 - start).max(0.0));
        // 时间轴在滚动条热区左侧，保留用户气泡右侧的点击空间。
        let mut messages = column;
        if column.w > 320.
            && view
                .rows
                .iter()
                .filter(|r| matches!(r.item.as_ref(), ChatItem::User(_)))
                .take(3)
                .count()
                == 3
        {
            messages.w -= SCROLLBAR_HIT;
        }
        draw_list(app, frame, list, messages, &paint, &mut view);
        draw_selection_bar(app, frame, list, column, &paint, &view);
        if let Some(menu) = &mut view.picker {
            let anchor = app
                .hits
                .agents
                .iter()
                .rev()
                .find_map(|(rect, target)| match target {
                    AgentTarget::Chat { address: a, part }
                        if *part == menu.kind.button() && a == &address =>
                    {
                        Some(*rect)
                    }
                    _ => None,
                })
                .unwrap_or(view.composer_rect);
            picker::draw(app, frame, &paint, menu, anchor);
        } else {
            composer::draw_popup(app, frame, column, &paint, &view);
        }
    }
    if let Some(dialog) = &mut view.permissions.dialog {
        permissions::draw(app, frame, &paint, dialog, view.composer_rect);
    }
    rewind::draw_dialog(app, frame, area, &paint);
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

    /// 24×24 的回复按钮。
    fn reply_button(
        &self,
        app: &mut App,
        frame: &mut Frame<'_>,
        at: Rect,
        index: usize,
        clip: Rect,
    ) {
        let hovered = button(app, at.intersect(clip), self.target(ChatPart::Reply(index)));
        if hovered {
            frame.rect_clipped(at, 6.0, self.chrome.wash2, clip);
        }
        let p = &*self.palette;
        let color = if hovered { p.text } else { p.text_dim };
        icons::reply(frame, center(at), color, clip);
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
    let mut end = open.x;
    if blocked
        && winc_agent::tree::is_local(paint.address)
        && bar.w > 320.
        && view.attached()
        && app
            .agents_hub()
            .borrow()
            .registry()
            .get(paint.address)
            .is_some_and(|t| !matches!(t.state(), State::Blocked(Some(winc_agent::Kind::Auth))))
    {
        let label = t!("agents-perm-respond");
        let w = frame.measure(small, label) + 22.;
        let rect = Rect::new(open.x - w - 6., open.y, w, open.h);
        let hover = button(app, rect, paint.target(ChatPart::ReviewPrompt));
        frame.rect_clipped(
            rect,
            7.,
            p.accent.alpha(if hover { 0.22 } else { 0.13 }),
            bar,
        );
        ui_text_small(frame, app, rect.x + 11., rect, label, p.accent, bar);
        end = rect.x;
    }
    let clip = Rect::new(x, bar.y, (end - 12.0 - x).max(0.0), bar.h);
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
    let record = !app.frame.incremental.partial;
    if record {
        view.painted_rows.clear();

        view.hover_rows.clear();
        view.settle_turn(paint.working);
        if view.find.as_ref().is_some_and(|f| f.dirty) {
            if view
                .find
                .as_ref()
                .is_some_and(|f| !f.field.text().trim().is_empty())
            {
                for i in 0..view.rows.len() {
                    if matches!(
                        view.rows[i].item.as_ref(),
                        ChatItem::User(_) | ChatItem::Assistant(_)
                    ) {
                        ensure_layout(app, frame, column.w, i, view);
                    }
                }
            }
            view.update_find();
        }
    }
    if view.rows.is_empty() && view.outgoing.is_empty() {
        view.content_h = 0.0;
        draw_empty(app, frame, list, column.w, paint, view.phase);
        return;
    }

    let geometry = view
        .geometry
        .take()
        .filter(|g| {
            g.width == column.w
                && g.font == app.fonts.ui
                && g.working == paint.working
                && g.open == view.open
                && g.truncated == view.truncated
                && g.local == view.media.local
        })
        .unwrap_or_else(|| {
            // 先得出每块的高度，再按滚动位置只画看得见的。
            view.row_tops.clear();
            let mut turns = Vec::new();
            let all = blocks(&view.rows, paint.working, |key| view.open.contains(&key));
            let mut places = Vec::with_capacity(all.len());
            let mut y = 20.0 + if view.truncated { 32.0 } else { 0.0 };
            let mut before = None;
            for (at, block) in all.iter().enumerate() {
                y += gap(view, before, block);
                let h = block_height(app, frame, column.w, (&all, at), paint, view);
                {
                    match block {
                        Block::Row(index) => {
                            let key = row_key(view, *index);
                            if matches!(&*view.rows[*index].item, ChatItem::User(_)) {
                                turns.push((key, y));
                            }
                            view.row_tops.insert(key, (y, h));
                        }
                        Block::Tools { range, .. } => {
                            for index in range.clone() {
                                view.row_tops.insert(row_key(view, index), (y, h));
                            }
                        }
                        _ => {}
                    }
                }
                places.push((y, h));
                y += h;
                before = Some(block);
            }

            crate::app::agents::chat::ChatGeometry {
                width: column.w,
                font: app.fonts.ui,
                working: paint.working,
                open: view.open.clone(),
                truncated: view.truncated,
                local: view.media.local,
                blocks: all,
                places,
                turns,
                bottom: y,
            }
        });
    let all = geometry.blocks.as_slice();
    let places = &geometry.places;
    let mut y = geometry.bottom;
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
    if record
        && let Some((key, local)) = view.pending_jump.take()
        && let Some(&(top, _)) = view.row_tops.get(&key)
    {
        view.scroll = top + local - list.h * 0.35;
    }
    if std::mem::take(&mut view.prepended) && !view.stick {
        view.scroll += (y + 24.0 - view.content_h).max(0.);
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
            if button(app, row.intersect(list), paint.target(ChatPart::Earlier)) {
                frame.rect_clipped(row, 6.0, paint.chrome.wash2, list);
            }
            divider(app, frame, row, t!("agents-chat-earlier"), paint, list);
        }
        let start = places.partition_point(|(top, h)| origin + top + h < list.y);
        for (at, &(top, h)) in places.iter().enumerate().skip(start) {
            if origin + top > list.bottom() {
                break;
            }
            let rect = Rect::new(column.x, origin + top, column.w, h);
            let owner = match all[at] {
                Block::Row(index) | Block::Changes { reply: index, .. } => Some(index),
                _ => None,
            };
            if record && let Some(index) = owner {
                let key = row_key(view, index);
                view.hover_rows.push((key, rect.intersect(list)));
            }
            draw_block(app, frame, rect, list, (all, at), paint, view);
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
            let x = paint.shimmer(app, frame, row.x, row, t!("agents-chat-working"), list);
            if let Some(ms) = view.elapsed().filter(|_| !cfg!(test)) {
                let time = duration(ms);
                let end = ui_text_small(frame, app, x + 8.0, row, &time, p.text_dim, list);
                // 位数增加时也留在重画的范围里。
                app.note_agent_spinner(Rect::new(x, row.y, end + 16.0 - x, row.h), list);
            }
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
    if view.picker.is_none()
        && view.permissions.dialog.is_none()
        && let Some((_, url)) = &view.hover_link
        && !url.is_empty()
    {
        let small = Font::ui(app.fonts.ui_small);
        let max_w = (column.w * 0.72).max(120.0).min(column.w);
        let shown = truncate_text(frame, small, url, (max_w - 20.0).max(0.0));
        let pill_w = (frame.measure(small, &shown).ceil() + 20.0).min(max_w);
        let pill = Rect::new(column.x, list.bottom() - 32.0, pill_w, 24.0);
        raised(frame, paint, pill, 7.0, paint.chrome.line, list);
        ui_text_small(frame, app, pill.x + 10.0, pill, &shown, p.text_muted, pill);
    }
    if geometry.turns.len() >= 3 && list.h > 144. && column.w > 300. && max > 0. {
        turn_rail(app, frame, paint, view, list, &geometry.turns);
    }
    view.geometry = Some(geometry);
    if let Some(thumb) = scrollbar_thumb(list, view.scroll, view.content_h) {
        let look = app.scrollbar_look(ScrollArea::AgentChat, 0, view.scroll, Some(list));
        crate::view::draw_thumb(frame, p, thumb, look);
    }
}

/// 窄轨道标记轮次，密集时均匀取样。顶部入口可检索所有已加载轮次。
fn turn_rail(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    view: &ChatView,
    list: Rect,
    turns: &[(usize, f32)],
) {
    let p = &paint.palette;
    let count = turns.len().min(((list.h - 52.) / 13.) as usize).min(32);
    let x = list.right() - SCROLLBAR_HIT - 16.;
    let top = list.y + list.h * 0.5 - count as f32 * 6.5;
    let heading = Rect::new(x, top - 21., 15., 20.);
    let hover = button(app, heading, paint.target(ChatPart::Timeline));
    for dy in [6., 10., 14.] {
        frame.rect_clipped(
            Rect::new(x + 2., heading.y + dy, 10., 1.3),
            0.6,
            if hover { p.accent } else { p.text_muted },
            list,
        );
    }
    let current = turns
        .partition_point(|(_, y)| *y <= view.scroll + list.h * 0.35 + 1.)
        .saturating_sub(1);
    let selected = if view.stick {
        count - 1
    } else {
        (current * (count - 1) + (turns.len() - 1) / 2) / (turns.len() - 1)
    };
    for i in 0..count {
        let index = i * (turns.len() - 1) / (count - 1);
        let key = turns[index].0;
        let hit = Rect::new(x, top + i as f32 * 13., 15., 13.);
        let hover = button(app, hit, paint.target(ChatPart::Turn(key)));
        let w = if hover || i == selected { 11. } else { 6. };
        frame.rect_clipped(
            Rect::new(x + 13. - w, hit.y + 5., w, 2.),
            1.,
            if hover || i == selected {
                p.accent
            } else {
                p.text_dim.alpha(0.55)
            },
            list,
        );
        if hover
            && let Some(row) = view
                .rows
                .iter()
                .find(|r| Arc::as_ptr(&r.item) as usize == key)
            && let ChatItem::User(text) = row.item.as_ref()
        {
            let font = Font::ui(app.fonts.ui_small);
            let preview = crate::app::agents::chat::composer::one_line_preview(text);
            let label = truncate_text(frame, font, &preview, (list.w * 0.65).min(380.));
            let width = frame.measure(font, &label) + 20.;
            let pill = Rect::new(x - width - 5., hit.y - 7., width, 27.);
            raised(frame, paint, pill, 7., paint.chrome.line, list);
            ui_text_small(frame, app, pill.x + 10., pill, &label, p.text, pill);
        }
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
    let step = |b: &Block| match b {
        Block::Tools { .. } => true,
        Block::Row(i) => matches!(&*view.rows[*i].item, ChatItem::Thinking(_)),
        _ => false,
    };
    match before {
        None => 0.0,
        Some(_) if user(block) => 24.0,
        // 气泡下面已经给操作按钮留了一行。
        Some(before) if user(before) => 6.0,
        // 展开的明细与下面的正文隔开。
        Some(Block::Tools { key, .. }) if view.open.contains(key) => 16.0,
        Some(Block::Worked { .. }) => 14.0,
        // 连续的步骤排得紧一些。
        Some(before) if step(before) && step(block) => 4.0,
        Some(_) => 12.0,
    }
}

/// 气泡里文字的最大宽度。
fn bubble_room(column: f32) -> f32 {
    (column * BUBBLE_SHARE - BUBBLE.0 * 2.0).max(24.0)
}

/// 消息第 `index` 行的键：内容不变时地址不变。
fn row_key(view: &ChatView, index: usize) -> usize {
    Arc::as_ptr(&view.rows[index].item) as usize
}

/// 折叠的用户消息中文字的高度；不折叠时为 `None`。
fn folded_height(
    view: &ChatView,
    index: usize,
    layout: &CachedMdLayout,
    font_size: f32,
) -> Option<f32> {
    let line = Look::Chat.line(font_size);
    (layout.height > line * FOLD_LINES.0).then(|| {
        if view.open.contains(&row_key(view, index)) {
            layout.height
        } else {
            line * FOLD_LINES.1
        }
    })
}

/// 排好第 `index` 行的正文；这一行没有需要排版的正文时返回 `false`。
fn ensure_layout(
    app: &App,
    frame: &mut Frame<'_>,
    width: f32,
    index: usize,
    view: &mut ChatView,
) -> bool {
    let row = view.rows[index].clone();
    let (room, text) = match &*row.item {
        ChatItem::User(text) => (
            bubble_room(width),
            winc_agent::board::split_board_context(text).0,
        ),
        ChatItem::Assistant(text) | ChatItem::Thinking(text) => (width, text.as_str()),
        _ => return false,
    };
    let key = row_key(view, index);
    if !(view.layouts.get(&key)).is_some_and(|l| l.fits(room, app.fonts.ui)) {
        let layout = match &row.doc {
            Some(doc) => layout_document(app, frame, room, doc, Look::Chat),
            None => layout_plain(app, frame, room, text),
        };
        view.layouts.insert(key, layout);
    }
    true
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
        Block::Tools { range, key } => return steps::tools_height(view, range.clone(), *key),
        Block::Changes { range, key, .. } => {
            return steps::changes_height(view, range.clone(), *key);
        }
        Block::Worked { range, .. } => {
            // 收起的回复也排好版：引用可能指向其中的文字，见 `jump_chat_cite`。
            for index in range.clone() {
                if matches!(&*view.rows[index].item, ChatItem::Assistant(_)) {
                    ensure_layout(app, frame, width, index, view);
                }
            }
            return steps::WORKED_H;
        }
        Block::Row(index) => *index,
    };
    let row = view.rows[index].clone();
    let room = bubble_room(width);
    let key = row_key(view, index);
    if !ensure_layout(app, frame, width, index, view) {
        return TOOL_H;
    }
    let cards_h = media::cards_height(view, index);
    let layout = &view.layouts[&key];
    if matches!(&*row.item, ChatItem::Thinking(_)) {
        return if view.open.contains(&key) {
            TOOL_H + layout.height + 6.0
        } else {
            TOOL_H
        };
    }
    if matches!(&*row.item, ChatItem::User(_)) {
        let mut extra_h = 0.0;
        let text_h = if let ChatItem::User(raw) = &*row.item {
            let (quotes, body) = split_user_cites(raw);
            if !quotes.is_empty() {
                if !(view.body_layouts.get(&key)).is_some_and(|l| l.fits(room, app.fonts.ui)) {
                    let body_layout = layout_plain(app, frame, room, &body);
                    view.body_layouts.insert(key, body_layout);
                }
                extra_h = quotes.len() as f32 * (CITE_CARD_H + CITE_CARD_GAP) + 2.0;
                let body_layout = &view.body_layouts[&key];
                folded_height(view, index, body_layout, app.fonts.ui)
                    .map_or(body_layout.height, |h| h + ACTION_H)
            } else {
                folded_height(view, index, layout, app.fonts.ui)
                    .map_or(layout.height, |h| h + ACTION_H)
            }
        } else {
            layout.height
        };
        text_h + extra_h + BUBBLE.1 * 2.0 + ACTION_H
    } else if has_actions(view, all, at, paint) {
        layout.height + cards_h + 6.0 + ACTION_H
    } else {
        layout.height + cards_h
    }
}

/// 第 `at` 块的下面是否有一排按钮；后面接着改动汇总时，按钮在汇总下面。
fn has_actions(view: &ChatView, all: &[Block], at: usize, paint: &Paint<'_>) -> bool {
    last_of_turn(&view.rows, all, at, paint.working)
        && !matches!(all.get(at + 1), Some(Block::Changes { .. }))
}

/// 消息的时间：当天只写时分，更早的带上日期。
fn clock(ms: i64) -> String {
    let (_, month, day, hour, minute, _) = crate::system::local_time_at(ms / 1000);
    let (_, this_month, today, ..) = crate::system::local_time();
    if (month, day) == (this_month, today) {
        format!("{hour:02}:{minute:02}")
    } else {
        format!("{month}/{day} {hour:02}:{minute:02}")
    }
}

/// 回复下面的一排按钮。最近的回复一直显示，较早的在鼠标移上去时显示；点击范围始终有效。
fn draw_reply_actions(
    app: &mut App,
    frame: &mut Frame<'_>,
    (x, y): (f32, f32),
    index: usize,
    paint: &Paint<'_>,
    view: &ChatView,
    list: Rect,
) {
    // 图标的左边与正文对齐。
    let copy = Rect::new(x - 6.0, y, 24.0, 24.0);
    let reply = Rect::new(copy.right() + 2.0, y, 24.0, 24.0);
    let part = ChatPart::Copy(index);
    let hovered = view.hover_row == Some(row_key(view, index));
    let latest = !(view.rows[index..].iter()).any(|r| matches!(&*r.item, ChatItem::User(_)));
    if !hovered && !latest && !view.copied(part) {
        button(app, copy.intersect(list), paint.target(part));
        button(
            app,
            reply.intersect(list),
            paint.target(ChatPart::Reply(index)),
        );
        return;
    }
    paint.copy_button(app, frame, copy, part, view.copied(part), list);
    paint.reply_button(app, frame, reply, index, list);
    if let Some(ms) = view.rows[index].meta.timestamp_ms.filter(|_| hovered) {
        let ink = paint.palette.text_dim;
        ui_text_small(
            frame,
            app,
            reply.right() + 6.0,
            reply,
            &clock(ms),
            ink,
            list,
        );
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
    view: &mut ChatView,
) {
    let index = match &all[block] {
        Block::Tools { range, key } => {
            return steps::draw_tools(app, frame, at, list, (range.clone(), *key), paint, view);
        }
        Block::Worked { key, ms, .. } => {
            return steps::draw_worked(app, frame, at, (*key, *ms), paint, view, list);
        }
        Block::Changes { range, key, reply } => {
            steps::draw_changes(app, frame, at, (range.clone(), *key), paint, view, list);
            let below = (at.x, at.bottom() - ACTION_H);
            return draw_reply_actions(app, frame, below, *reply, paint, view, list);
        }
        Block::Row(index) => *index,
    };
    let p = &*paint.palette;
    let key = row_key(view, index);
    let record = !app.frame.incremental.partial;
    let now = std::time::Instant::now();
    let sel_range = view
        .selection
        .as_ref()
        .filter(|s| s.row_key == key && !s.is_empty())
        .map(|s| s.range());
    let flash_range = view
        .cite_flash
        .as_ref()
        .filter(|f| f.row_key == key)
        .map(|f| (f.range.clone(), f.alpha(now)))
        .filter(|(_, a)| *a > 0.01)
        .or_else(|| {
            view.find
                .as_ref()
                .and_then(|f| f.hits.get(f.index))
                .filter(|(k, _)| *k == key)
                .map(|(_, r)| (r.clone(), 0.85))
        });
    let item = Arc::clone(&view.rows[index].item);
    match &*item {
        ChatItem::User(raw) => {
            let (quotes, _) = split_user_cites(raw);
            let is_body = !quotes.is_empty() && view.body_layouts.contains_key(&key);
            let Some(layout) = view.layout_for_row(key, is_body) else {
                return;
            };
            let bubble_h = (at.h - ACTION_H).max(0.0);
            let cite_h = if quotes.is_empty() {
                0.0
            } else {
                quotes.len() as f32 * (CITE_CARD_H + CITE_CARD_GAP) + 2.0
            };
            let bubble_w = if quotes.is_empty() {
                layout.width + BUBBLE.0 * 2.0
            } else {
                bubble_room(at.w).min(layout.width.max(220.0)) + BUBBLE.0 * 2.0
            };
            let bubble = Rect::new(at.right() - bubble_w, at.y, bubble_w, bubble_h);
            frame.rect_clipped(bubble, BUBBLE_RADIUS, paint.chrome.wash2, list);

            let mut text_y = bubble.y + BUBBLE.1;
            if !quotes.is_empty() {
                let small = Font::ui(app.fonts.ui_small);
                for (ci, quote) in quotes.iter().enumerate() {
                    let card = Rect::new(
                        bubble.x + BUBBLE.0 - 4.0,
                        text_y - 2.0,
                        (bubble.w - BUBBLE.0 * 2.0 + 8.0).max(20.0),
                        CITE_CARD_H,
                    );
                    let hovered = button(
                        app,
                        card.intersect(list),
                        paint.target(ChatPart::JumpCite(index, ci)),
                    );
                    frame.rect_clipped(
                        card,
                        6.0,
                        if hovered {
                            paint.chrome.wash2
                        } else {
                            p.editor_bg.alpha(if p.dark { 0.45 } else { 0.65 })
                        },
                        list,
                    );
                    frame.rect_clipped(
                        Rect::new(card.x + 5.0, card.y + 5.0, 2.0, card.h - 10.0),
                        1.0,
                        p.accent.alpha(0.7),
                        list,
                    );
                    let one_line = quote
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .unwrap_or("");
                    let shown = truncate_text(frame, small, one_line, (card.w - 18.0).max(0.0));
                    ui_text_small(frame, app, card.x + 12.0, card, &shown, p.text_muted, list);
                    text_y += CITE_CARD_H + CITE_CARD_GAP;
                }
                text_y += 2.0;
            }
            let hidden = (text_y - bubble.y) + layout.height + BUBBLE.1 - bubble.h;
            let text_h = if hidden > 0.0 {
                (bubble.bottom() - BUBBLE.1 - ACTION_H - text_y).max(0.0)
            } else {
                layout.height
            };
            let text_rect = Rect::new(bubble.x, text_y, bubble_w, text_h);
            let origin = (bubble.x + BUBBLE.0, text_y);
            let clip = text_rect.intersect(list);
            frame.within(clip, |frame| {
                draw_layout_highlighted(
                    app,
                    frame,
                    origin,
                    layout,
                    clip,
                    sel_range.clone(),
                    flash_range.clone(),
                    None,
                );
            });
            let layout_width = layout.width;
            let folded = folded_height(view, index, layout, app.fonts.ui).is_some();
            if record {
                view.painted_rows.push(PaintedRow {
                    index,
                    row_key: key,
                    is_body_layout: is_body,
                    role: CiteRole::User,
                    origin,
                    clip,
                });
            }
            if folded {
                let label = if view.open.contains(&key) {
                    t!("agents-chat-less")
                } else {
                    t!("agents-chat-more")
                };
                let x = bubble.x + BUBBLE.0;
                let row = Rect::new(x, bubble.bottom() - BUBBLE.1 - 22.0, layout_width, 22.0);
                let hovered = button(app, row.intersect(list), paint.target(ChatPart::Fold(key)));
                let color = if hovered { p.text } else { p.text_muted };
                ui_text_small(frame, app, x, row, label, color, list);
            }
            let _ = cite_h;
            // 用户气泡下方靠右操作条：复制 + 回复 + 编辑重发 + 回退到这里。
            let act_y = bubble.bottom() + 2.0;
            let rewind_rect = Rect::new(bubble.right() - 24.0, act_y, 24.0, 24.0);
            let edit_rect = Rect::new(rewind_rect.x - 26.0, act_y, 24.0, 24.0);
            let local = winc_agent::tree::is_local(paint.address);
            let reply_rect = if local {
                Rect::new(edit_rect.x - 26.0, act_y, 24.0, 24.0)
            } else {
                rewind_rect
            };
            let copy_rect = Rect::new(reply_rect.x - 26.0, act_y, 24.0, 24.0);
            let copy_part = ChatPart::Copy(index);
            if view.hover_row != Some(key) && !view.copied(copy_part) {
                // 平时不显示，点击范围照常登记。
                for (rect, part) in [
                    (copy_rect, copy_part),
                    (reply_rect, ChatPart::Reply(index)),
                    (edit_rect, ChatPart::EditResend(index)),
                    (rewind_rect, ChatPart::OpenRewind(Some(index))),
                ]
                .into_iter()
                .take(if local { 4 } else { 2 })
                {
                    button(app, rect.intersect(list), paint.target(part));
                }
                return;
            }
            if let Some(ms) = view.rows[index].meta.timestamp_ms {
                let time = clock(ms);
                let w = frame.measure(Font::ui(app.fonts.ui_small), &time);
                let x = copy_rect.x - w - 6.0;
                if x >= at.x {
                    ui_text_small(frame, app, x, copy_rect, &time, p.text_dim, list);
                }
            }
            paint.copy_button(
                app,
                frame,
                copy_rect,
                copy_part,
                view.copied(copy_part),
                list,
            );
            paint.reply_button(app, frame, reply_rect, index, list);
            if !local {
                return;
            }
            let edit_hov = button(
                app,
                edit_rect.intersect(list),
                paint.target(ChatPart::EditResend(index)),
            );
            if edit_hov {
                frame.rect_clipped(edit_rect, 6.0, paint.chrome.wash2, list);
            }
            icons::pencil(
                frame,
                center(edit_rect),
                if edit_hov { p.text } else { p.text_dim },
                list,
            );
            let rw_hov = button(
                app,
                rewind_rect.intersect(list),
                paint.target(ChatPart::OpenRewind(Some(index))),
            );
            if rw_hov {
                frame.rect_clipped(rewind_rect, 6.0, paint.chrome.wash2, list);
            }
            icons::history(
                frame,
                center(rewind_rect),
                if rw_hov { p.text } else { p.text_dim },
                list,
            );
        }
        ChatItem::Assistant(_) => {
            let Some(layout) = view.layouts.get(&key) else {
                return;
            };
            let hovered_link = view
                .hover_link
                .as_ref()
                .filter(|(k, _)| *k == key)
                .map(|(_, u)| u.as_str());
            draw_layout_highlighted(
                app,
                frame,
                (at.x, at.y),
                layout,
                list,
                sel_range,
                flash_range,
                hovered_link,
            );
            if record {
                view.painted_rows.push(PaintedRow {
                    index,
                    row_key: key,
                    is_body_layout: false,
                    role: CiteRole::Assistant,
                    origin: (at.x, at.y),
                    clip: list,
                });
            }
            for (n, (header, _)) in layout.codes.iter().enumerate() {
                let header = Rect::new(at.x + header.x, at.y + header.y, header.w, CODE_HEADER);
                if header.bottom() < list.y || header.y > list.bottom() {
                    continue;
                }
                let part = ChatPart::CopyCode(index, n);
                let copy = Rect::new(header.right() - 30.0, header.y + 4.0, 26.0, 26.0);
                paint.copy_button(app, frame, copy, part, view.copied(part), list);
            }
            let mut bottom = at.y + layout.height;
            if has_actions(view, all, block, paint) {
                let below = (at.x, bottom + 6.);
                draw_reply_actions(app, frame, below, index, paint, view, list);
                bottom += 6. + ACTION_H;
            }
            media::draw_cards(
                app,
                frame,
                Rect::new(at.x, bottom, at.w, 0.),
                list,
                paint,
                view,
                index,
            );
        }
        ChatItem::Interrupted => {
            divider(app, frame, at, t!("agents-chat-interrupted"), paint, list);
        }
        ChatItem::Compacted => {
            divider(app, frame, at, t!("agents-chat-compacted"), paint, list);
        }
        ChatItem::Thinking(text) => {
            let layout = view.layouts.get(&key);
            steps::draw_thinking(app, frame, at, key, text, layout, paint, view, list);
        }
        ChatItem::Error(text) => {
            let small = Font::ui(app.fonts.ui_small);
            let text = truncate_text(frame, small, text, at.w);
            ui_text_small(frame, app, at.x, at, &text, paint.palette.error, list);
        }
        ChatItem::Tool { .. } => {}
    }
}

/// 选中消息文字后显示的浮动引用条。
fn draw_selection_bar(
    app: &mut App,
    frame: &mut Frame<'_>,
    list: Rect,
    column: Rect,
    paint: &Paint<'_>,
    view: &ChatView,
) {
    if app.selecting_chat_text() {
        return;
    }
    let Some(sel) = &view.selection else {
        return;
    };
    if sel.is_empty() {
        return;
    }
    let Some(painted) = view.painted_rows.iter().find(|p| p.row_key == sel.row_key) else {
        return;
    };
    let Some(layout) = view.layout_for_row(painted.row_key, painted.is_body_layout) else {
        return;
    };
    let rects = layout.selection_rects(sel.range());
    if rects.is_empty() {
        return;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for r in rects {
        min_x = min_x.min(painted.origin.0 + r.x);
        min_y = min_y.min(painted.origin.1 + r.y);
        max_x = max_x.max(painted.origin.0 + r.right());
        max_y = max_y.max(painted.origin.1 + r.bottom());
    }
    if max_y < list.y || min_y > list.bottom() {
        return;
    }
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let small = Font::ui(app.fonts.ui_small);
    let quote_label = t!("agents-chat-quote");
    let copy_label = t!("agents-chat-copy-selection");
    let quote_w = 26.0 + frame.measure(small, quote_label).ceil() + 10.0;
    let copy_w = 26.0 + frame.measure(small, copy_label).ceil() + 10.0;
    let bar_w = quote_w + 1.0 + copy_w + 8.0;
    let bar_h = 32.0;
    let center_x = (min_x + max_x) / 2.0;
    let x = (center_x - bar_w / 2.0).clamp(column.x, (column.right() - bar_w).max(column.x));
    let y = if min_y - bar_h - 8.0 >= list.y + 4.0 {
        min_y - bar_h - 8.0
    } else {
        (max_y + 8.0).min((list.bottom() - bar_h - 4.0).max(list.y + 4.0))
    };
    let bar = Rect::new(x.round(), y.round(), bar_w.round(), bar_h);
    raised(frame, paint, bar, 9.0, chrome.line, app.layout.editor);

    let q_rect = Rect::new(bar.x + 4.0, bar.y + 4.0, quote_w, bar_h - 8.0);
    let q_hov = button(app, q_rect, paint.target(ChatPart::QuoteSelection));
    if q_hov {
        frame.rect_clipped(q_rect, 6.0, chrome.wash2, bar);
    }
    let q_ink = if q_hov { p.accent } else { p.text };
    icons::quote(
        frame,
        (q_rect.x + 13.0, q_rect.y + q_rect.h / 2.0),
        q_ink,
        bar,
    );
    ui_text_small(frame, app, q_rect.x + 24.0, q_rect, quote_label, q_ink, bar);

    let sep = Rect::new(q_rect.right(), bar.y + 8.0, 1.0, bar_h - 16.0);
    frame.rect_clipped(sep, 0.0, chrome.line, bar);

    let c_rect = Rect::new(sep.right(), bar.y + 4.0, copy_w, bar_h - 8.0);
    let c_hov = button(app, c_rect, paint.target(ChatPart::CopySelection));
    if c_hov {
        frame.rect_clipped(c_rect, 6.0, chrome.wash2, bar);
    }
    let c_ink = if c_hov { p.text } else { p.text_muted };
    icons::copy(
        frame,
        (c_rect.x + 13.0, c_rect.y + c_rect.h / 2.0),
        c_ink,
        bar,
    );
    ui_text_small(frame, app, c_rect.x + 24.0, c_rect, copy_label, c_ink, bar);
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
    frame.rect_clipped(bubble, BUBBLE_RADIUS, paint.chrome.wash2, clip);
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
