//! 聊天输入框、附件缩略图条、底部工具栏、快捷建议胶囊与补全/历史浮窗。

use cpui_render::{Color, Font, Frame, Rect, Stroke, StrokeStyle};
use winc_agent::transcript::{ChatAgent, format_model_name, format_tokens};
use winc_i18n::t;

use super::{Paint, arrow, button, draw_notice, raised};
use crate::app::agents::chat::composer::PopupKind;
use crate::app::agents::chat::controls::{
    PermTone, compact_supported, context_percent, effort_bars, effort_label, permission_label,
    permission_tone,
};
use crate::app::agents::chat::{ChatPart, ChatView};
use crate::app::{App, Focus};
use crate::icons::{self, Direction};
use crate::view::agents::{draw_rounded_border, truncate_text};
use crate::view::{AREA_LINE, center, fields, ui_text_small};

/// 附件缩略图条的高度（逻辑像素）。
const STRIP_H: f32 = 62.0;
/// 单张引用卡片的高度与间距（逻辑像素）。
const CITE_ROW_H: f32 = 48.0;
const CITE_GAP: f32 = 6.0;
/// 输入框内同时完整展示的引用卡片数量上限（超出时显示计数提示）。
const VISIBLE_CITES: usize = 3;
/// 缩略图正方形边长（逻辑像素）。
const THUMB: f32 = 52.0;
/// 输入框卡片的圆角（逻辑像素）。
const RADIUS: f32 = 20.0;
/// 工具栏高度（逻辑像素）。
const BAR_H: f32 = 40.0;
/// 工具栏内按钮高度（逻辑像素）。
const CTRL_H: f32 = 26.0;
/// 浮窗每一行的高度（逻辑像素）。
const POPUP_ROW_H: f32 = 32.0;
/// 快捷建议胶囊高度（逻辑像素）。
const CHIP_H: f32 = 30.0;

/// 绘制输入框卡片和它上方的提示或快捷建议，返回最上沿纵坐标。
pub(super) fn draw_composer(
    app: &mut App,
    frame: &mut Frame<'_>,
    column: Rect,
    paint: &Paint<'_>,
    view: &mut ChatView,
) -> f32 {
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let focused = app.focus == Focus::AgentChat
        && !app.panes.drawing_background
        && view.find.is_none()
        && view.picker.is_none()
        && view.permissions.dialog.is_none();
    let (pad_x, pad_top) = (14.0, 11.0);
    view.cite_area = Rect::default();
    let visible = if column.h < 430. { 1 } else { VISIBLE_CITES };
    let shown_cites = view.cites.len().min(visible);
    let cites_h = if shown_cites == 0 {
        0.0
    } else {
        shown_cites as f32 * (CITE_ROW_H + CITE_GAP) + 2.0
    };
    let strip_h = if view.attachments.is_empty() {
        0.0
    } else {
        STRIP_H
    };
    let text_w = (column.w - pad_x * 2.0 - 28.0).max(1.0);
    let main_focused = focused && view.active_cite_note.is_none();
    let wrap = fields::wrap_ui_area(app, frame, text_w, &mut view.field, main_focused);
    let (min_lines, max_lines) = if view.expanded { (4, 16) } else { (1, 8) };
    let lines = wrap.lines().clamp(min_lines, max_lines) as f32;
    let h = pad_top + cites_h + strip_h + lines * AREA_LINE + BAR_H;
    let card = Rect::new(column.x, column.bottom() - h - 16.0, column.w, h);
    view.composer_rect = card;

    // 聚焦时只把细边加深一点，不用强调色。
    let ink = Color::hex(if p.dark { 0xFF_FFFF } else { 0x00_0000 });
    let border = ink.alpha(if focused { 0.18 } else { 0.10 });
    raised(frame, paint, card, RADIUS, border, app.layout.editor);

    // 右上角展开 / 收起按钮。
    let expand_rect = Rect::new(card.right() - 32.0, card.y + 8.0, 24.0, 24.0);
    let expand_hovered = button(app, expand_rect, paint.target(ChatPart::Expand));
    if expand_hovered {
        frame.rect_clipped(expand_rect, 6.0, chrome.wash2, card);
    }
    let expand_color = if expand_hovered { p.text } else { p.text_dim };
    if view.expanded {
        icons::shrink(frame, center(expand_rect), expand_color, card);
    } else {
        icons::expand(frame, center(expand_rect), expand_color, card);
    }

    // 待发送引用卡片条。
    if !view.cites.is_empty() {
        let cite_area = Rect::new(
            card.x + pad_x,
            card.y + pad_top - 1.0,
            (card.w - pad_x * 2.0 - 28.0).max(0.0),
            cites_h,
        );
        draw_cites(app, frame, cite_area, view, paint, focused, card);
    }

    // 附件缩略图条。
    if !view.attachments.is_empty() {
        let strip = Rect::new(
            card.x + pad_x,
            card.y + pad_top + cites_h - 1.0,
            (card.w - pad_x * 2.0 - 28.0).max(0.0),
            STRIP_H - 6.0,
        );
        draw_attachments(app, frame, strip, view, paint, card);
    }

    let inner = Rect::new(
        card.x + pad_x,
        card.y + pad_top + cites_h + strip_h,
        text_w,
        lines * AREA_LINE,
    );
    let caret = frame.within(card, |frame| {
        fields::draw_ui_area(
            app,
            frame,
            inner,
            &mut view.field,
            wrap,
            &t!("agents-chat-placeholder", name = paint.name),
            main_focused,
        )
    });
    // 整张卡片都能点进输入框（工具栏和引用卡片按钮在 `hits.agents` 中优先级更高）。
    view.field.view.area = card;
    if caret.is_some() {
        app.ime.cursor = caret;
    }

    let bar = Rect::new(card.x, card.bottom() - BAR_H, card.w, BAR_H);
    let blocked = app.chat_blocked(paint.address);
    draw_toolbar(app, frame, bar, blocked, paint, view, card);

    let top = draw_edit_banner(app, frame, card, paint, view);
    let top = if top < card.y || view.permissions.dialog.is_some() {
        top
    } else {
        draw_notice(app, frame, card, blocked, paint, view)
    };
    if top < card.y || view.popup.is_open() || view.permissions.dialog.is_some() {
        return top;
    }
    let empty = !view.has_sendable_draft();
    if !paint.working && empty && view.suggestions_open {
        return draw_suggestions(app, frame, column, card.y - 10.0, paint, view);
    }
    card.y
}

/// 编辑历史消息重发时显示在输入框上方的横幅（带取消按钮）。
fn draw_edit_banner(
    app: &mut App,
    frame: &mut Frame<'_>,
    card: Rect,
    paint: &Paint<'_>,
    view: &ChatView,
) -> f32 {
    if view.editing_rewind.is_none() {
        return card.y;
    }
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let bar = Rect::new(card.x, card.y - 42.0, card.w, 34.0);
    let clip = app.layout.editor;
    frame.rect_clipped(bar, 10.0, p.accent.alpha(0.10), clip);
    draw_rounded_border(frame, bar, 10.0, p.accent.alpha(0.35), clip);
    icons::pencil(frame, (bar.x + 14.0, bar.y + bar.h / 2.0), p.accent, bar);

    let small = Font::ui(app.fonts.ui_small);
    let cancel_label = t!("agents-chat-edit-cancel");
    let cancel_w = frame.measure(small, cancel_label).ceil() + 18.0;
    let cancel_rect = Rect::new(
        bar.right() - cancel_w - 6.0,
        bar.y + 5.0,
        cancel_w,
        bar.h - 10.0,
    );
    let hov = button(app, cancel_rect, paint.target(ChatPart::CancelEdit));
    if hov {
        frame.rect_clipped(cancel_rect, 6.0, chrome.wash2, bar);
    }
    ui_text_small(
        frame,
        app,
        cancel_rect.x + 9.0,
        cancel_rect,
        cancel_label,
        if hov { p.text } else { p.text_muted },
        bar,
    );

    let text = truncate_text(
        frame,
        small,
        t!("agents-chat-edit-banner"),
        (cancel_rect.x - bar.x - 32.0).max(0.0),
    );
    ui_text_small(frame, app, bar.x + 26.0, bar, &text, p.text, bar);
    bar.y
}

/// 绘制输入框上方的待发送引用卡片（最多同时展示 [`VISIBLE_CITES`] 张，每张带独立批注框和移除按钮）。
fn draw_cites(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    view: &mut ChatView,
    paint: &Paint<'_>,
    composer_focused: bool,
    clip: Rect,
) {
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let small = Font::ui(app.fonts.ui_small);
    let total = view.cites.len();
    let visible = (area.h / (CITE_ROW_H + CITE_GAP)).floor() as usize;
    let skip = view.cite_start.min(total.saturating_sub(visible));
    view.cite_start = skip;
    let mut area = area;
    if total > visible {
        view.cite_area = area;
        let nav = 58.;
        area.w = (area.w - nav).max(1.);
        let controls = Rect::new(area.right(), area.y, nav, CITE_ROW_H);
        let label = if visible == 1 {
            format!("{}/{total}", skip + 1)
        } else {
            format!("{}–{}/{total}", skip + 1, skip + visible)
        };
        ui_text_small(
            frame,
            app,
            controls.x + 6.,
            Rect::new(controls.x, controls.y, nav, 20.),
            &label,
            p.text_muted,
            clip,
        );
        for (offset, enabled, start, dir) in [
            (4., skip > 0, skip.saturating_sub(visible), Direction::Left),
            (
                31.,
                skip + visible < total,
                skip + visible,
                Direction::Right,
            ),
        ] {
            let r = Rect::new(controls.x + offset, controls.y + 21., 25., 25.);
            if enabled && button(app, r, paint.target(ChatPart::ShowCites(start))) {
                frame.rect_clipped(r, 6., chrome.wash2, clip);
            }
            icons::chevron(
                frame,
                center(r),
                8.,
                dir,
                if enabled {
                    p.text
                } else {
                    p.text_dim.alpha(0.4)
                },
                clip,
            );
        }
    }
    let mut y = area.y;
    let active_note = view.active_cite_note;
    let note_placeholder = t!("agents-chat-cite-note-placeholder");

    for cite in view.cites.iter_mut().skip(skip).take(visible) {
        let card = Rect::new(area.x, y, area.w, CITE_ROW_H);
        let note_focused = composer_focused && active_note == Some(cite.id);
        let border = if note_focused {
            p.accent.alpha(0.45)
        } else {
            chrome.line
        };
        frame.rect_clipped(card, 8.0, chrome.wash, clip);
        draw_rounded_border(frame, card, 8.0, border, clip);
        frame.rect_clipped(
            Rect::new(card.x + 6.0, card.y + 6.0, 2.0, card.h - 12.0),
            1.0,
            p.accent.alpha(0.75),
            clip,
        );

        // 第一行：引用原文单行摘录 + 右上角 × 移除按钮。
        let rm = Rect::new(card.right() - 22.0, card.y + 4.0, 18.0, 18.0);
        let rm_hovered = button(
            app,
            rm.intersect(clip),
            paint.target(ChatPart::RemoveCite(cite.id)),
        );
        if rm_hovered {
            frame.rect_clipped(rm, 5.0, chrome.wash2, clip);
        }
        icons::close(
            frame,
            center(rm),
            8.0,
            if rm_hovered { p.text } else { p.text_dim },
            clip,
        );
        let head = Rect::new(
            card.x + 14.0,
            card.y + 3.0,
            (rm.x - card.x - 18.0).max(0.0),
            19.0,
        );
        let excerpt = cite
            .text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        let shown = truncate_text(frame, small, excerpt, head.w);
        ui_text_small(frame, app, head.x, head, &shown, p.text_muted, clip);

        // 第二行：独立单行批注输入框（「回复这一段…」）。
        let note_rect = Rect::new(card.x + 14.0, card.y + 23.0, (card.w - 22.0).max(0.0), 21.0);
        let _ = button(
            app,
            note_rect.intersect(clip),
            paint.target(ChatPart::FocusCiteNote(cite.id)),
        );
        let caret = fields::draw_form_field(
            app,
            frame,
            note_rect,
            &mut cite.note,
            note_placeholder,
            note_focused,
        );
        if caret.is_some() {
            app.ime.cursor = caret;
        }
        y += CITE_ROW_H + CITE_GAP;
    }
}

/// 绘制输入框顶部的附件缩略图条。
fn draw_attachments(
    app: &mut App,
    frame: &mut Frame<'_>,
    strip: Rect,
    view: &mut ChatView,
    paint: &Paint<'_>,
    clip: Rect,
) {
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let attachments = &view.attachments;
    let small = Font::ui(app.fonts.ui_small);
    let widths: Vec<f32> = attachments
        .iter()
        .map(|att| {
            if att.is_image {
                THUMB
            } else {
                let name = truncate_text(frame, small, &att.name, 140.0);
                frame.measure(small, &name).ceil() + 44.0
            }
        })
        .collect();
    // 文件挤不下时提供前后翻页，保证发出的每个附件都能看到并单独移除。
    let paged = widths.iter().sum::<f32>() + 10.0 * (widths.len() - 1) as f32 > strip.w;
    let nav = if paged { 22.0 } else { 0.0 };
    let start = if paged {
        view.attachment_start.min(attachments.len() - 1)
    } else {
        0
    };
    view.attachment_start = start;
    let mut x = strip.x + nav;
    let right = strip.right() - nav;
    let mut next = start;
    for (index, att) in attachments.iter().enumerate().skip(start) {
        if index > start && x + widths[index] > right {
            break;
        }
        let w = widths[index].min((right - x).max(1.0));
        let h = if att.is_image { THUMB } else { 34.0 };
        let tile = Rect::new(x, strip.y + (strip.h - h) / 2.0, w, h);
        next = index + 1;
        if att.is_image {
            frame.rect_clipped(tile, 10.0, chrome.wash, clip);
            if let Some(thumb) = &att.thumb {
                let inner = tile.inset(1.0, 1.0);
                let scale =
                    (inner.w / thumb.width.max(1) as f32).min(inner.h / thumb.height.max(1) as f32);
                let dw = (thumb.width as f32 * scale).round().max(1.0);
                let dh = (thumb.height as f32 * scale).round().max(1.0);
                let dest = Rect::new(
                    inner.x + (inner.w - dw) / 2.0,
                    inner.y + (inner.h - dh) / 2.0,
                    dw,
                    dh,
                );
                frame.within(inner.intersect(clip), |frame| {
                    frame.pixels_scaled(dest, thumb.width, thumb.height, &thumb.rgba, inner);
                });
            } else {
                icons::image(frame, center(tile), p.text_dim, clip);
            }
            draw_rounded_border(frame, tile, 10.0, chrome.line, clip);
        } else {
            frame.rect_clipped(tile, 8.0, chrome.wash, clip);
            draw_rounded_border(frame, tile, 8.0, chrome.line, clip);
            let icon_end = crate::view::draw_file_icon(
                frame,
                app,
                (tile.x + 10.0, tile.y + tile.h / 2.0),
                &att.name,
                clip,
            );
            let small = Font::ui(app.fonts.ui_small);
            let name = truncate_text(
                frame,
                small,
                &att.name,
                (tile.right() - 22.0 - icon_end).max(0.0),
            );
            ui_text_small(frame, app, icon_end + 6.0, tile, &name, p.text, clip);
        }
        if button(
            app,
            tile.intersect(clip),
            paint.target(ChatPart::OpenAttachment(index)),
        ) {
            draw_rounded_border(frame, tile, 9.0, p.accent, clip);
        }
        if att.is_image {
            super::media::annotate_button(app, frame, tile, clip, paint, index);
        }
        // 右上角 × 移除按钮。
        let rm = Rect::new(tile.right() - 9.0, tile.y - 4.0, 16.0, 16.0);
        let hovered = button(
            app,
            rm.intersect(clip),
            paint.target(ChatPart::RemoveAttachment(index)),
        );
        let bg = if hovered { p.error } else { p.editor_bg };
        frame.rect_clipped(rm, 8.0, bg, clip);
        draw_rounded_border(frame, rm, 8.0, chrome.line, clip);
        let x_color = if hovered {
            p.text_on_accent
        } else {
            p.text_muted
        };
        icons::close(frame, center(rm), 7.5, x_color, clip);
        x = tile.right() + 10.0;
    }
    for (enabled, offset, x, direction) in [
        (start > 0, start.saturating_sub(1), strip.x, Direction::Left),
        (
            next < attachments.len(),
            next,
            right + 3.0,
            Direction::Right,
        ),
    ] {
        if !enabled {
            continue;
        }
        let rect = Rect::new(x, strip.y + 10.0, nav - 3.0, 36.0);
        if button(app, rect, paint.target(ChatPart::ShowAttachment(offset))) {
            frame.rect_clipped(rect, 7.0, chrome.wash2, clip);
        }
        icons::chevron(frame, center(rect), 8.0, direction, p.text, clip);
    }
}

/// 绘制底部工具栏：左侧为附件/命令/历史/模型/思考强度/授权模式，右侧为上下文/建议/发送或停止。
fn draw_toolbar(
    app: &mut App,
    frame: &mut Frame<'_>,
    bar: Rect,
    blocked: bool,
    paint: &Paint<'_>,
    view: &ChatView,
    card: Rect,
) {
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let small = Font::ui(app.fonts.ui_small);
    let cy = bar.y + (bar.h - CTRL_H) / 2.0 - 1.0;

    // ---- 右侧一组 ----
    let empty = !view.has_sendable_draft();
    let stop = paint.working && empty;
    let ready = !empty
        && !blocked
        && view.saving_images == 0
        && !view.media.annotating()
        && view.attached();
    let send = Rect::new(
        bar.right() - 36.0,
        bar.y + (bar.h - 28.0) / 2.0 - 1.0,
        28.0,
        28.0,
    );
    let part = if stop { ChatPart::Stop } else { ChatPart::Send };
    let send_hovered = button(app, send, paint.target(part));
    let (scx, scy) = center(send);
    if stop {
        let wash = if send_hovered {
            p.text
        } else {
            p.text.alpha(0.86)
        };
        frame.rect_clipped(send, 14.0, wash, card);
        frame.rect_clipped(
            Rect::new(scx - 4.5, scy - 4.5, 9.0, 9.0),
            2.0,
            p.editor_bg,
            card,
        );
    } else {
        let (fill, ink) = match (ready, send_hovered) {
            (true, true) => (p.text, p.editor_bg),
            (true, false) => (p.text.alpha(0.86), p.editor_bg),
            (false, _) => (chrome.wash2, p.text_dim),
        };
        frame.rect_clipped(send, 14.0, fill, card);
        arrow(frame, (scx, scy), true, ink, card);
    }

    let mut right = send.x - 6.0;
    right = super::schedule::toolbar(app, frame, paint, view, right, bar);
    // ✨ 快捷建议开关。
    let spark = Rect::new(right - CTRL_H, cy, CTRL_H, CTRL_H);
    let spark_hovered = button(app, spark, paint.target(ChatPart::QuickActions));
    if spark_hovered {
        frame.rect_clipped(spark, 7.0, chrome.wash2, card);
    }
    let spark_color = if spark_hovered {
        p.text
    } else if view.suggestions_open {
        p.text_muted
    } else {
        p.text_dim.alpha(0.5)
    };
    icons::sparkle(frame, center(spark), spark_color, card);
    right = spark.x - 4.0;

    if (!view.tasks.rows.is_empty() || !view.tasks.background.is_empty()) && right > bar.x + 72. {
        let r = Rect::new(right - CTRL_H, cy, CTRL_H, CTRL_H);
        let hover = button(app, r, paint.target(ChatPart::ToggleTasks));
        if hover || !view.tasks.hidden {
            frame.rect_clipped(r, 7., chrome.wash2, card);
        }
        icons::list_view(
            frame,
            center(r),
            if view.tasks.hidden && !view.has_running_background() {
                p.text_muted
            } else {
                p.accent
            },
            card,
        );
        right = r.x - 4.;
    }

    // 📚 上下文用量（有 token 时显示数字如 `320k`）。
    let agent = app.chat_agent(paint.address).unwrap_or(ChatAgent::Claude);
    let busy = paint.working || blocked;
    let token_label = view.meta.context_tokens.map(format_tokens);
    let pct = view
        .meta
        .context_tokens
        .and_then(|tok| context_percent(tok, view.meta.context_window));
    let ctx_text_w = token_label
        .as_deref()
        .map_or(0.0, |s| frame.measure(small, s).ceil() + 5.0);
    let ctx_w = 24.0 + ctx_text_w;
    if (token_label.is_some() || (compact_supported(agent) && !busy))
        && right - ctx_w > bar.x + 120.0
    {
        let ctx_rect = Rect::new(right - ctx_w, cy, ctx_w, CTRL_H);
        let ctx_hovered = !busy && button(app, ctx_rect, paint.target(ChatPart::ContextMenu));
        if ctx_hovered {
            frame.rect_clipped(ctx_rect, 7.0, chrome.wash2, card);
        }
        let ctx_color = if pct.is_some_and(|v| v >= 85) {
            chrome.need
        } else if ctx_hovered {
            p.text
        } else {
            p.text_muted
        };
        let mid = (ctx_rect.x + 12.0, ctx_rect.y + ctx_rect.h / 2.0);
        if let Some(pct) = pct {
            // 知道窗口大小时画成用量环。
            let track = p.text_dim.alpha(0.3);
            icons::progress_ring(frame, mid, pct as f32 / 100.0, ctx_color, track, card);
        } else {
            icons::layers(frame, mid, ctx_color, card);
        }
        if let Some(label) = &token_label {
            ui_text_small(
                frame,
                app,
                ctx_rect.x + 22.0,
                ctx_rect,
                label,
                ctx_color,
                card,
            );
        }
        right = ctx_rect.x - 6.0;
    }

    // ---- 左侧一组 ----
    let mut x = bar.x + 10.0;
    let icon_buttons = [
        (ChatPart::Attach, 0u8),
        (ChatPart::Commands, 1u8),
        (ChatPart::History, 2u8),
        (ChatPart::OpenRewind(None), 3u8),
    ];
    for (part, kind) in icon_buttons {
        if kind == 3 && !winc_agent::tree::is_local(paint.address) {
            continue;
        }
        if x + CTRL_H > right {
            break;
        }
        let rect = Rect::new(x, cy, CTRL_H, CTRL_H);
        let active = match part {
            ChatPart::Commands => view.popup.kind == PopupKind::Slash,
            ChatPart::OpenRewind(_) => app.agents.chat.rewind_dialog.is_some(),
            _ => false,
        };
        let hovered = button(app, rect, paint.target(part))
            || view
                .picker
                .as_ref()
                .is_some_and(|p| p.kind.button() == part);
        if hovered || active {
            frame.rect_clipped(rect, 7.0, chrome.wash2, card);
        }
        let color = if hovered || active {
            p.text
        } else {
            p.text_muted
        };
        let mid = center(rect);
        match kind {
            0 => icons::plus(frame, mid, 12.0, color, card),
            1 => commands_icon(frame, mid, color, card),
            2 => icons::clock(frame, mid, color, card),
            _ => icons::rollback(frame, mid, color, card),
        }
        x = rect.right() + 2.0;
    }

    // 模型选择（绘制期间 `view` 已从 `app.agents.chat.views` 取出，直接读传入的 `view`）。
    let raw_model = view.selected_model();
    let model_text = view
        .current_model()
        .map(|m| m.label.clone())
        .or_else(|| raw_model.map(format_model_name))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| t!("agents-chat-model").to_owned());
    let mut model_text = truncate_text(frame, small, &model_text, 128.0);
    if view.catalog.model_pending() && !model_text.ends_with('…') {
        model_text.push('…');
    }
    let model_w = frame.measure(small, &model_text).ceil() + 26.0;
    if (raw_model.is_some() || view.can_select_model(agent)) && x + 4.0 + model_w <= right {
        x += 4.0;
        let rect = Rect::new(x, cy, model_w, CTRL_H);
        let hovered = !busy
            && view.can_select_model(agent)
            && button(app, rect, paint.target(ChatPart::ModelMenu))
            || view
                .picker
                .as_ref()
                .is_some_and(|p| p.kind.button() == ChatPart::ModelMenu);
        if hovered {
            frame.rect_clipped(rect, 7.0, chrome.wash2, card);
        }
        let color = if hovered { p.text } else { p.text_muted };
        let end = ui_text_small(frame, app, rect.x + 8.0, rect, &model_text, color, card);
        if !busy && view.can_select_model(agent) {
            icons::chevron(
                frame,
                (end + 8.0, rect.y + rect.h / 2.0),
                6.5,
                Direction::Down,
                p.text_dim,
                card,
            );
        }
        x = rect.right() + 2.0;
    }

    // 思考强度（仅对支持的 agent 显示）。
    if view.has_efforts(agent) {
        let effort_raw = view.selected_effort();
        let bars = effort_raw.map_or(2, effort_bars);
        let label = effort_raw.map_or_else(|| t!("agents-chat-effort"), effort_label);
        let pending;
        let label = if view.catalog.effort_pending() {
            pending = format!("{label}…");
            pending.as_str()
        } else {
            label
        };
        let eff_w = 18.0 + frame.measure(small, label).ceil() + 22.0;
        if x + eff_w <= right {
            let rect = Rect::new(x, cy, eff_w, CTRL_H);
            let hovered = !busy
                && !view.catalog.switching()
                && button(app, rect, paint.target(ChatPart::EffortMenu))
                || view
                    .picker
                    .as_ref()
                    .is_some_and(|p| p.kind.button() == ChatPart::EffortMenu);
            if hovered {
                frame.rect_clipped(rect, 7.0, chrome.wash2, card);
            }
            let color = if hovered { p.text } else { p.text_muted };
            signal_bars(
                frame,
                (rect.x + 12.0, rect.y + rect.h / 2.0),
                bars,
                color,
                p.text_dim.alpha(0.35),
                card,
            );
            let end = ui_text_small(frame, app, rect.x + 22.0, rect, label, color, card);
            if !busy {
                icons::chevron(
                    frame,
                    (end + 8.0, rect.y + rect.h / 2.0),
                    6.5,
                    Direction::Down,
                    p.text_dim,
                    card,
                );
            }
            x = rect.right() + 2.0;
        }
    }

    // 授权模式（Claude / Codex 显示）。
    if winc_agent::tree::is_local(paint.address)
        && matches!(agent, ChatAgent::Claude | ChatAgent::Codex)
    {
        let perm = view
            .permissions
            .current
            .or(view.meta.permission.as_deref())
            .unwrap_or("default");
        let label = permission_label(perm);
        let pending;
        let label = if view.permissions.pending {
            pending = format!("{label}…");
            pending.as_str()
        } else {
            label
        };
        let tone = permission_tone(perm);
        let perm_w = 24.0 + frame.measure(small, label).ceil() + 10.0;
        if x + perm_w <= right {
            let rect = Rect::new(x, cy, perm_w, CTRL_H);
            let hovered = (!busy || (blocked && agent == ChatAgent::Codex))
                && button(app, rect, paint.target(ChatPart::PermissionMenu));
            if hovered {
                frame.rect_clipped(rect, 7.0, chrome.wash2, card);
            }
            let color = match (tone, hovered) {
                (PermTone::Warn, _) => chrome.need,
                (PermTone::Plan, _) => p.accent,
                (PermTone::Neutral, true) => p.text,
                (PermTone::Neutral, false) => p.text_muted,
            };
            let mid = (rect.x + 12.0, rect.y + rect.h / 2.0);
            if tone == PermTone::Warn {
                icons::shield(frame, mid, color, card);
            } else {
                icons::shield_check(frame, mid, color, card);
            }
            ui_text_small(frame, app, rect.x + 22.0, rect, label, color, card);
        }
    }
}

/// 同心圆「命令」图标（对应 Alma 的 `◎`）。
fn commands_icon(frame: &mut Frame<'_>, (cx, cy): (f32, f32), color: Color, clip: Rect) {
    frame.stroke_rounded(
        Rect::new(cx - 5.5, cy - 5.5, 11.0, 11.0),
        5.5,
        StrokeStyle::new(1.25),
        color,
        clip,
    );
    frame.stroke_rounded(
        Rect::new(cx - 2.75, cy - 2.75, 5.5, 5.5),
        2.75,
        StrokeStyle::new(1.1),
        color,
        clip,
    );
    frame.rect_clipped(Rect::new(cx - 1.0, cy - 1.0, 2.0, 2.0), 1.0, color, clip);
}

/// 三格强度柱状图标。
fn signal_bars(
    frame: &mut Frame<'_>,
    (cx, cy): (f32, f32),
    level: u8,
    on: Color,
    off: Color,
    clip: Rect,
) {
    let bottom = cy + 4.5;
    for (i, h) in [3.5_f32, 6.5, 9.5].into_iter().enumerate() {
        let color = if (i as u8) < level { on } else { off };
        let rect = Rect::new(cx - 4.5 + i as f32 * 3.5, bottom - h, 2.0, h);
        frame.rect_clipped(rect, 1.0, color, clip);
    }
}

/// 绘制输入框上方的快捷建议胶囊（最多一行，超出宽度时跳过后续胶囊）。
fn draw_suggestions(
    app: &mut App,
    frame: &mut Frame<'_>,
    column: Rect,
    bottom: f32,
    paint: &Paint<'_>,
    view: &ChatView,
) -> f32 {
    let suggestions = app.chat_suggestions_for(paint.address, view);
    if suggestions.is_empty() {
        return bottom + 10.0;
    }
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let small = Font::ui(app.fonts.ui_small);
    let y = bottom - CHIP_H;
    let mut x = column.x;
    let mut drew = false;
    for (index, suggestion) in suggestions.iter().enumerate() {
        let text_w = frame.measure(small, &suggestion.label).ceil();
        let w = (10.0 + 16.0 + text_w + 8.0 + 18.0 + 7.0).min(column.right() - x);
        if w < 64.0 {
            break;
        }
        let chip = Rect::new(x, y, w, CHIP_H);
        let hovered = button(app, chip, paint.target(ChatPart::Suggestion(index)));
        frame.rect_clipped(
            chip,
            CHIP_H / 2.0,
            if hovered {
                chrome.wash2
            } else if p.dark {
                chrome.wash
            } else {
                p.editor_bg
            },
            app.layout.editor,
        );
        draw_rounded_border(frame, chip, CHIP_H / 2.0, chrome.line, app.layout.editor);
        icons::sparkle(
            frame,
            (chip.x + 16.0, chip.y + chip.h / 2.0),
            p.text_dim,
            chip,
        );
        let shown = truncate_text(frame, small, &suggestion.label, chip.w - 58.0);
        ui_text_small(frame, app, chip.x + 26.0, chip, &shown, p.text_muted, chip);
        let badge = Rect::new(chip.right() - 23.0, chip.y + 6.0, 18.0, 18.0);
        frame.rect_clipped(badge, 9.0, chrome.wash2, chip);
        let (bcx, bcy) = center(badge);
        let tip = bcy - 3.5;
        let strokes = [
            Stroke::Line(bcx, bcy + 3.5, bcx, tip),
            Stroke::Line(bcx - 2.6, tip + 2.6, bcx, tip),
            Stroke::Line(bcx, tip, bcx + 2.6, tip + 2.6),
        ];
        frame.stroke(
            &strokes,
            1.25,
            if hovered { p.text } else { p.text_dim },
            chip,
        );
        x = chip.right() + 8.0;
        drew = true;
    }
    if drew { y } else { bottom + 10.0 }
}

/// 在消息列表之后绘制浮动的 `/` 命令、`@` 文件或历史消息浮窗，保证层级和点击优先级在最上方。
pub(super) fn draw_popup(
    app: &mut App,
    frame: &mut Frame<'_>,
    column: Rect,
    paint: &Paint<'_>,
    view: &ChatView,
) {
    if view.popup.kind == PopupKind::None {
        return;
    }
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let empty_hint = match view.popup.kind {
        PopupKind::Mention { .. } if view.popup.items.is_empty() => {
            Some(t!("agents-chat-mention-empty"))
        }
        _ => None,
    };
    let rows = view
        .popup
        .items
        .len()
        .max(usize::from(empty_hint.is_some()))
        .min(8);
    if rows == 0 {
        return;
    }
    let pad = 6.0;
    let h = rows as f32 * POPUP_ROW_H + pad * 2.0;
    let w = column.w.min(460.0);
    let top = (view.composer_rect.y - h - 8.0).max(app.layout.editor.y + 8.0);
    let card = Rect::new(column.x, top, w, h);
    raised(frame, paint, card, 12.0, chrome.line, app.layout.editor);

    let small = Font::ui(app.fonts.ui_small);
    if let Some(hint) = empty_hint {
        let row = Rect::new(card.x + 12.0, card.y + pad, card.w - 24.0, POPUP_ROW_H);
        ui_text_small(frame, app, row.x, row, hint, p.text_dim, card);
        return;
    }
    let first = view.popup.selected.saturating_sub(rows - 1);
    for (index, item) in view.popup.items.iter().enumerate().skip(first).take(rows) {
        let row = Rect::new(
            card.x + pad,
            card.y + pad + (index - first) as f32 * POPUP_ROW_H,
            card.w - pad * 2.0,
            POPUP_ROW_H,
        );
        let hovered = button(app, row, paint.target(ChatPart::PopupItem(index)));
        if index == view.popup.selected || hovered {
            frame.rect_clipped(row, 8.0, chrome.wash2, card);
        }
        let mut x = row.x + 10.0;
        if item.is_file {
            x = crate::view::draw_file_icon(
                frame,
                app,
                (x, row.y + row.h / 2.0),
                &item.label,
                card,
            ) + 6.0;
        }
        let label_room = if item.detail.is_empty() {
            (row.right() - 10.0 - x).max(0.0)
        } else {
            (row.w * 0.48).min(row.right() - 10.0 - x).max(0.0)
        };
        let label = truncate_text(frame, small, &item.label, label_room);
        let end = ui_text_small(frame, app, x, row, &label, p.text, card);
        if !item.detail.is_empty() {
            let room = (row.right() - 10.0 - end - 10.0).max(0.0);
            let detail = truncate_text(frame, small, &item.detail, room);
            ui_text_small(frame, app, end + 10.0, row, &detail, p.text_dim, card);
        }
    }
}
