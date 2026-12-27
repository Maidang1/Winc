//! 回退作业弹窗：选择历史用户消息节点、异步显示代码变更摘要并三选一恢复模式。

use cpui_render::{Color, Font, FontWeight, Frame, Rect, StrokeStyle};
use winc_agent::rewind::RewindMode;
use winc_i18n::t;

use super::{Paint, button, raised};
use crate::app::App;
use crate::app::agents::chat::ChatPart;
use crate::app::agents::chat::rewind::{format_diff_summary, mode_label, point_preview_label};
use crate::icons;
use crate::view::agents::{draw_rounded_border, truncate_text};
use crate::view::{center, ui_baseline, ui_text_small};

const ROW_H: f32 = 30.0;
const RADIO_H: f32 = 28.0;
const MAX_VISIBLE_ROWS: usize = 6;

/// 若回退弹窗打开，在对话视图最上层绘制半透明遮罩与居中浮卡。
pub(super) fn draw_dialog(app: &mut App, frame: &mut Frame<'_>, area: Rect, paint: &Paint<'_>) {
    let Some(dialog) = app.agents.chat.rewind_dialog.clone() else {
        return;
    };
    if dialog.address != paint.address {
        return;
    }
    let p = &*paint.palette;
    let chrome = &paint.chrome;
    let backdrop = Color::hex(0x00_0000).alpha(if p.dark { 0.45 } else { 0.25 });
    frame.rect_clipped(area, 0.0, backdrop, area);
    let _ = button(app, area, paint.target(ChatPart::RewindCancel));

    let shown_rows = dialog.points.len().clamp(1, MAX_VISIBLE_ROWS);
    let list_h = shown_rows as f32 * ROW_H + 8.0;
    let card_w = (area.w - 48.0).clamp(300.0, 520.0);
    let has_error = dialog.error.is_some() || dialog.preview_error.is_some();
    let card_h = (50.0
        + list_h
        + 12.0
        + 26.0
        + 10.0
        + 3.0 * RADIO_H
        + if has_error { 32.0 } else { 0.0 }
        + 58.0)
        .min((area.h - 48.0).max(200.0));
    let card = Rect::new(
        (area.x + (area.w - card_w) / 2.0).round(),
        (area.y + (area.h - card_h) / 2.0).round(),
        card_w.round(),
        card_h.round(),
    );
    raised(frame, paint, card, 14.0, chrome.line, area);
    let _ = button(app, card, paint.target(ChatPart::RewindCard));

    // ---- 头部 ----
    let header = Rect::new(card.x + 18.0, card.y + 12.0, card.w - 36.0, 30.0);
    let title_font = Font::ui(app.fonts.ui + 1.0).weight(FontWeight::SEMIBOLD);
    let title = t!("agents-chat-rewind");
    frame.text(
        title_font,
        (header.x, ui_baseline(app, header, app.fonts.ui + 1.0)),
        title,
        p.text,
        card,
    );
    let close_rect = Rect::new(card.right() - 36.0, card.y + 14.0, 24.0, 24.0);
    let close_hov = button(app, close_rect, paint.target(ChatPart::RewindCancel));
    if close_hov {
        frame.rect_clipped(close_rect, 6.0, chrome.wash2, card);
    }
    icons::close(
        frame,
        center(close_rect),
        10.0,
        if close_hov { p.text } else { p.text_muted },
        card,
    );

    let small = Font::ui(app.fonts.ui_small);
    let mut y = card.y + 50.0;

    // ---- 节点列表 ----
    let list_box = Rect::new(card.x + 16.0, y, card.w - 32.0, list_h);
    frame.rect_clipped(list_box, 9.0, chrome.wash, card);
    draw_rounded_border(frame, list_box, 9.0, chrome.line, card);
    if dialog.points.is_empty() {
        let empty = Rect::new(list_box.x + 12.0, list_box.y, list_box.w - 24.0, list_box.h);
        ui_text_small(
            frame,
            app,
            empty.x,
            empty,
            t!("agents-chat-rewind-none"),
            p.text_dim,
            card,
        );
    } else {
        let start = if dialog.points.len() <= MAX_VISIBLE_ROWS {
            0
        } else {
            let half = MAX_VISIBLE_ROWS / 2;
            dialog
                .selected
                .saturating_sub(half)
                .min(dialog.points.len() - MAX_VISIBLE_ROWS)
        };
        let end = (start + MAX_VISIBLE_ROWS).min(dialog.points.len());
        for (slot, index) in (start..end).enumerate() {
            let point = &dialog.points[index];
            let row = Rect::new(
                list_box.x + 4.0,
                list_box.y + 4.0 + slot as f32 * ROW_H,
                list_box.w - 8.0,
                ROW_H,
            );
            let active = index == dialog.selected;
            let hovered = button(app, row, paint.target(ChatPart::RewindSelectPoint(index)));
            if active {
                frame.rect_clipped(row, 7.0, p.accent.alpha(0.14), card);
            } else if hovered {
                frame.rect_clipped(row, 7.0, chrome.wash2, card);
            }
            let badge = format!("#{}", index + 1);
            let bx = ui_text_small(
                frame,
                app,
                row.x + 10.0,
                row,
                &badge,
                if active { p.accent } else { p.text_dim },
                card,
            );
            let label = point_preview_label(&point.text);
            let has_code = point.checkpoint_tree.is_some();
            let tail_w = if has_code { 20.0 } else { 4.0 };
            let shown = truncate_text(
                frame,
                small,
                &label,
                (row.right() - tail_w - bx - 10.0).max(0.0),
            );
            ui_text_small(
                frame,
                app,
                bx + 8.0,
                row,
                &shown,
                if active { p.text } else { p.text_muted },
                card,
            );
            if has_code {
                frame.rect_clipped(
                    Rect::new(row.right() - 12.0, row.y + row.h / 2.0 - 3.0, 6.0, 6.0),
                    3.0,
                    p.accent.alpha(0.75),
                    card,
                );
            }
        }
    }
    y = list_box.bottom() + 12.0;

    // ---- 代码变更摘要 ----
    let status_row = Rect::new(card.x + 18.0, y, card.w - 36.0, 24.0);
    let (status_text, status_color) = if dialog.loading_checkpoints || dialog.preview_loading {
        (t!("agents-chat-rewind-checking").to_owned(), p.text_muted)
    } else if let Some(diff) = &dialog.preview {
        (format_diff_summary(diff), p.text_muted)
    } else if dialog
        .current_point()
        .is_some_and(|pt| pt.checkpoint_tree.is_none())
    {
        (
            t!("agents-chat-rewind-no-checkpoint").to_owned(),
            p.text_dim,
        )
    } else {
        (t!("agents-chat-rewind-no-changes").to_owned(), p.text_dim)
    };
    let status_shown = truncate_text(frame, small, &status_text, status_row.w);
    ui_text_small(
        frame,
        app,
        status_row.x,
        status_row,
        &status_shown,
        status_color,
        card,
    );
    y = status_row.bottom() + 8.0;

    // ---- 三选一恢复模式 ----
    let available = dialog
        .current_point()
        .map(|pt| pt.modes.as_slice())
        .unwrap_or(&[]);
    for mode in [RewindMode::Both, RewindMode::Conversation, RewindMode::Code] {
        let enabled = available.contains(&mode);
        let selected = dialog.mode == mode && enabled;
        let row = Rect::new(card.x + 16.0, y, card.w - 32.0, RADIO_H);
        let hovered = enabled && button(app, row, paint.target(ChatPart::RewindSelectMode(mode)));
        if hovered {
            frame.rect_clipped(row, 7.0, chrome.wash2, card);
        }
        let ring = Rect::new(row.x + 8.0, row.y + (row.h - 14.0) / 2.0, 14.0, 14.0);
        let ring_color = if selected {
            p.accent
        } else if enabled {
            p.text_dim
        } else {
            p.text_dim.alpha(0.35)
        };
        frame.stroke_rounded(ring, 7.0, StrokeStyle::new(1.3), ring_color, card);
        if selected {
            frame.rect_clipped(ring.inset(3.5, 3.5), 3.5, p.accent, card);
        }
        let ink = if !enabled {
            p.text_dim.alpha(0.5)
        } else if selected {
            p.text
        } else {
            p.text_muted
        };
        ui_text_small(
            frame,
            app,
            ring.right() + 10.0,
            row,
            mode_label(mode),
            ink,
            card,
        );
        y += RADIO_H;
    }

    // ---- 错误或警示 ----
    if let Some(err) = dialog.error.as_deref().or(dialog.preview_error.as_deref()) {
        let err_row = Rect::new(card.x + 18.0, y + 4.0, card.w - 36.0, 24.0);
        let shown = truncate_text(frame, small, err, err_row.w);
        ui_text_small(frame, app, err_row.x, err_row, &shown, p.error, card);
    }

    // ---- 底部按钮 ----
    let footer_y = card.bottom() - 44.0;
    let can_confirm = dialog.can_confirm();
    let confirm_label = if dialog.running {
        t!("agents-chat-rewind-running")
    } else {
        t!("agents-chat-rewind-confirm")
    };
    let confirm_w = frame.measure(small, confirm_label).ceil().max(64.0) + 24.0;
    let confirm_rect = Rect::new(card.right() - 16.0 - confirm_w, footer_y, confirm_w, 30.0);
    let confirm_hov =
        can_confirm && button(app, confirm_rect, paint.target(ChatPart::RewindConfirm));
    let (fill, ink) = match (can_confirm, confirm_hov) {
        (true, false) => (p.accent_fill, p.text_on_accent),
        (true, true) => (p.accent_fill.alpha(0.88), p.text_on_accent),
        (false, _) => (chrome.wash2, p.text_dim),
    };
    frame.rect_clipped(confirm_rect, 8.0, fill, card);
    let cw = frame.measure(small, confirm_label);
    ui_text_small(
        frame,
        app,
        confirm_rect.x + (confirm_rect.w - cw) / 2.0,
        confirm_rect,
        confirm_label,
        ink,
        card,
    );

    let cancel_label = t!("common-cancel");
    let cancel_w = frame.measure(small, cancel_label).ceil().max(56.0) + 22.0;
    let cancel_rect = Rect::new(confirm_rect.x - 8.0 - cancel_w, footer_y, cancel_w, 30.0);
    let cancel_hov =
        !dialog.running && button(app, cancel_rect, paint.target(ChatPart::RewindCancel));
    if cancel_hov {
        frame.rect_clipped(cancel_rect, 8.0, chrome.wash2, card);
    }
    draw_rounded_border(frame, cancel_rect, 8.0, chrome.line, card);
    let xw = frame.measure(small, cancel_label);
    ui_text_small(
        frame,
        app,
        cancel_rect.x + (cancel_rect.w - xw) / 2.0,
        cancel_rect,
        cancel_label,
        if cancel_hov { p.text } else { p.text_muted },
        card,
    );
}
