//! Native CPUI Kanban Boards view (`doc.agents` tab).
//!
//! Layout and interactions ported from Alma's `desktop-native/internal/app/bd_page.go`:
//! - Header strip: board switcher dropdown, auto-run pill, git-share badge, Sync issues,
//!   Sync from agents (Gather), Board settings.
//! - Four fixed columns (`To do`, `In progress`, `Review`, `Done`) with drag-and-drop
//!   insertion bar, per-column scroll, horizontal overflow scroll, and inline `Add card`.
//! - Overlays: board switcher popover, card detail & follow-up modal, board settings/new modal.

use cpui_render::{Color, Font, FontWeight, Frame, Rect, Stroke, StrokeStyle};
use winc_agent::board::{
    Board, Card, CardEventKind, CardLiveStatus, Column, card_live_status, card_needs_you,
};
use winc_i18n::t;

use super::shell::WorkbenchChrome;
use super::{AgentColors, draw_rounded_border, truncate_text};
use crate::app::agents::AgentTarget;
use crate::app::agents::board::{BoardDialogForm, BoardField, BoardPart, CardDetailForm};
use crate::app::{App, Focus, Hover};
use crate::field::TextField;
use crate::icons::{self, Direction};
use crate::view::{center, fields, ui_baseline, ui_text, ui_text_small};

const HEADER_H: f32 = 42.0;
const PAD_X: f32 = 14.0;
const COL_MIN_W: f32 = 236.0;
const COL_GAP: f32 = 10.0;
const COL_HEAD_H: f32 = 34.0;
const COL_PAD: f32 = 6.0;
const CARD_GAP: f32 = 6.0;
const CARD_RADIUS: f32 = 9.0;
const CARD_PAD_X: f32 = 10.0;
const CARD_PAD_Y: f32 = 9.0;

fn col_title(col: Column) -> &'static str {
    match col {
        Column::Todo => t!("agents-boards-col-todo"),
        Column::Doing => t!("agents-boards-col-doing"),
        Column::Review => t!("agents-boards-col-review"),
        Column::Done => t!("agents-boards-col-done"),
    }
}

pub(super) fn hit_btn(app: &mut App, rect: Rect, part: BoardPart) -> bool {
    let target = AgentTarget::Board(part);
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    app.hits.agents.push((rect, target));
    hovered
}

/// Draws the Boards icon (three vertical bars inside a rounded rectangle).
pub(crate) fn draw_kanban_icon(
    frame: &mut Frame<'_>,
    rect: Rect,
    color: Color,
    clip: Rect,
) {
    let s = (rect.w.min(rect.h) / 16.0).max(0.5);
    let (cx, cy) = center(rect);
    let box_rect = Rect::new(cx - 6.0 * s, cy - 6.0 * s, 12.0 * s, 12.0 * s);
    frame.stroke_rounded(box_rect, 2.0 * s, StrokeStyle::new((1.25 * s).max(1.0)), color, clip);
    let sw = (1.3 * s).max(1.0);
    let strokes = [
        Stroke::Line(cx - 2.8 * s, cy - 3.0 * s, cx - 2.8 * s, cy + 2.2 * s),
        Stroke::Line(cx, cy - 3.0 * s, cx, cy + 0.5 * s),
        Stroke::Line(cx + 2.8 * s, cy - 3.0 * s, cx + 2.8 * s, cy + 3.0 * s),
    ];
    frame.stroke(&strokes, sw, color, clip);
}

/// Draws the full Boards view inside `app.layout.editor`.
pub(in crate::view) fn draw(app: &mut App, frame: &mut Frame<'_>) {
    let area = app.layout.editor;
    let p = std::sync::Arc::clone(&app.palette);
    let chrome = WorkbenchChrome::of(&p);
    let colors = AgentColors::of(&p);
    frame.surface(area, p.editor_bg);
    if area.w < 40.0 || area.h < 40.0 {
        return;
    }

    let selected = app.ensure_selected_board();
    let (board, boards_list) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let all: Vec<Board> = hub.boards.boards().into_iter().cloned().collect();
        let cur = selected.as_deref().and_then(|id| hub.boards.board(id).cloned());
        (cur, all)
    };

    if let Some(board) = board {
        let top = draw_header(app, frame, area, &chrome, &board);
        let top = draw_issue_error_banner(app, frame, area, top, &colors, &board);
        let board_rect = Rect::new(area.x, top, area.w, (area.bottom() - top).max(0.0));
        app.agents.board.board_rect = board_rect;
        app.agents.board.card_rects.clear();
        draw_columns(app, frame, board_rect, &chrome, &colors, &board);
        draw_drag_ghost(app, frame, board_rect, &chrome);
    } else {
        super::empty::board::draw(app, frame, area, chrome);
    }

    // Overlays rendered on top of columns.
    if app.agents.board.switcher_open {
        draw_switcher(app, frame, area, &chrome, &boards_list);
    }
    if let Some(mut det) = app.agents.board.detail.take() {
        draw_detail_modal(app, frame, area, &chrome, &colors, &mut det);
        app.agents.board.detail = Some(det);
    }
    if let Some(mut dlg) = app.agents.board.dialog.take() {
        draw_board_dialog(app, frame, area, &chrome, &colors, &mut dlg);
        app.agents.board.dialog = Some(dlg);
    }
}

fn draw_header(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: &WorkbenchChrome,
    board: &Board,
) -> f32 {
    let bar = Rect::new(area.x, area.y, area.w, HEADER_H);
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);

    let mut x = bar.x + PAD_X;
    let icon_r = Rect::new(x, bar.y + (HEADER_H - 16.0) / 2.0, 16.0, 16.0);
    draw_kanban_icon(frame, icon_r, chrome.mute, bar);
    x += 22.0;

    // Board switcher button.
    let name = truncate_text(frame, ui_font, &board.name, (bar.w * 0.35).max(80.0));
    let nw = frame.measure(ui_font, &name) + 28.0;
    let sw_rect = Rect::new(x, bar.y + (HEADER_H - 26.0) / 2.0, nw, 26.0);
    app.agents.board.switcher_anchor = sw_rect;
    let sw_hov = hit_btn(app, sw_rect, BoardPart::SwitchBoard);
    if sw_hov || app.agents.board.switcher_open {
        frame.rect_clipped(sw_rect, 7.0, chrome.wash2, bar);
    }
    let nx = ui_text(frame, app, sw_rect.x + 8.0, sw_rect, &name, chrome.ink, bar);
    icons::chevron(
        frame,
        (nx + 10.0, sw_rect.y + sw_rect.h / 2.0),
        7.0,
        Direction::Down,
        chrome.mute,
        bar,
    );
    x = sw_rect.right() + 8.0;

    // Auto-run pill.
    if board.parallel > 0 {
        let label = t!("agents-boards-auto-run-on", count = board.parallel);
        let pw = frame.measure(small_font, &label) + 20.0;
        let pill = Rect::new(x, bar.y + (HEADER_H - 22.0) / 2.0, pw, 22.0);
        frame.rect_clipped(pill, 11.0, chrome.wash, bar);
        draw_rounded_border(frame, pill, 11.0, chrome.line, bar);
        ui_text_small(frame, app, pill.x + 10.0, pill, &label, chrome.mute, bar);
        x = pill.right() + 6.0;
    }

    // Git-shared project badge.
    if board.project_dir.is_some() {
        let label = t!("agents-boards-project-badge");
        let bw = frame.measure(small_font, label) + 14.0;
        let badge = Rect::new(x, bar.y + (HEADER_H - 22.0) / 2.0, bw, 22.0);
        frame.rect_clipped(badge, 11.0, chrome.wash, bar);
        ui_text_small(frame, app, badge.x + 7.0, badge, label, chrome.dim, bar);
    }

    // Right-aligned actions.
    let mut right = bar.right() - PAD_X;
    let settings_lbl = t!("agents-boards-settings");
    let sw = frame.measure(small_font, settings_lbl) + 20.0;
    let srect = Rect::new(right - sw, bar.y + (HEADER_H - 26.0) / 2.0, sw, 26.0);
    let shov = hit_btn(app, srect, BoardPart::OpenSettings);
    if shov {
        frame.rect_clipped(srect, 7.0, chrome.wash2, bar);
    }
    ui_text_small(
        frame,
        app,
        srect.x + 10.0,
        srect,
        settings_lbl,
        if shov { chrome.ink } else { chrome.mute },
        bar,
    );
    right = srect.x - 6.0;

    let gather_lbl = t!("agents-boards-gather");
    let gw = frame.measure(small_font, gather_lbl) + 20.0;
    let grect = Rect::new(right - gw, bar.y + (HEADER_H - 26.0) / 2.0, gw, 26.0);
    if grect.x > sw_rect.right() + 8.0 {
        let ghov = hit_btn(app, grect, BoardPart::Gather);
        if ghov {
            frame.rect_clipped(grect, 7.0, chrome.wash2, bar);
        }
        ui_text_small(
            frame,
            app,
            grect.x + 10.0,
            grect,
            gather_lbl,
            if ghov { chrome.ink } else { chrome.mute },
            bar,
        );
        right = grect.x - 6.0;
    }

    if board.issue_sync.is_some() {
        let sync_lbl = t!("agents-boards-sync-issues-now");
        let iw = frame.measure(small_font, sync_lbl) + 20.0;
        let irect = Rect::new(right - iw, bar.y + (HEADER_H - 26.0) / 2.0, iw, 26.0);
        if irect.x > sw_rect.right() + 8.0 {
            let ihov = hit_btn(app, irect, BoardPart::SyncIssues);
            if ihov {
                frame.rect_clipped(irect, 7.0, chrome.wash2, bar);
            }
            ui_text_small(
                frame,
                app,
                irect.x + 10.0,
                irect,
                sync_lbl,
                if ihov { chrome.ink } else { chrome.mute },
                bar,
            );
        }
    }

    let sep = Rect::new(area.x, bar.bottom() - 1.0, area.w, 1.0);
    frame.rect_clipped(sep, 0.0, chrome.line, area);
    bar.bottom()
}

fn draw_issue_error_banner(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    top: f32,
    colors: &AgentColors,
    board: &Board,
) -> f32 {
    let Some(err) = board.issue_sync.as_ref().and_then(|s| s.last_error.as_deref()) else {
        return top;
    };
    let banner = Rect::new(area.x + PAD_X, top + 6.0, (area.w - PAD_X * 2.0).max(0.0), 26.0);
    frame.rect_clipped(banner, 7.0, colors.err.alpha(0.12), area);
    draw_rounded_border(frame, banner, 7.0, colors.err.alpha(0.35), area);
    let font = Font::ui(app.fonts.ui_small);
    let text = truncate_text(frame, font, err, (banner.w - 18.0).max(0.0));
    ui_text_small(frame, app, banner.x + 9.0, banner, &text, colors.err, area);
    banner.bottom() + 4.0
}

fn draw_columns(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    chrome: &WorkbenchChrome,
    colors: &AgentColors,
    board: &Board,
) {
    let col_w = ((rect.w - 2.0 * PAD_X - 3.0 * COL_GAP) / 4.0).max(COL_MIN_W);
    let scroll_x = app.agents.board.scroll_x.round();
    let drag_over = app.agents.board.drag_over;
    let dragging_id = app.board_dragging_card().map(str::to_owned);
    let (reg, connected) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        (
            hub.registry().clone(),
            *hub.state() == winc_agent::ConnectionState::Ready,
        )
    };
    let col_bg = if app.palette.dark {
        Color::hex(0xFFFFFF).alpha(0.032)
    } else {
        Color::hex(0x141822).alpha(0.03)
    };

    for (ci, &col) in Column::ALL.iter().enumerate() {
        let cx = rect.x + PAD_X + ci as f32 * (col_w + COL_GAP) - scroll_x;
        let col_rect = Rect::new(cx, rect.y + 8.0, col_w, (rect.h - 18.0).max(0.0));
        app.agents.board.col_rects[ci] = col_rect;
        if col_rect.intersect(rect).w <= 0.0 {
            continue;
        }
        let col_clip = col_rect.intersect(rect);
        let hovered_col = drag_over.is_some_and(|(dc, _)| dc == col);
        frame.rect_clipped(
            col_rect,
            10.0,
            if hovered_col { chrome.wash2 } else { col_bg },
            col_clip,
        );

        let cards: Vec<Card> = app
            .agents_hub()
            .borrow()
            .boards
            .cards_in(&board.id, col)
            .into_iter()
            .cloned()
            .collect();

        // Column header.
        let head = Rect::new(col_rect.x + 8.0, col_rect.y, col_rect.w - 16.0, COL_HEAD_H);
        let title_end = ui_text(frame, app, head.x + 2.0, head, col_title(col), chrome.ink, col_clip);
        if !cards.is_empty() {
            ui_text_small(
                frame,
                app,
                title_end + 8.0,
                head,
                &cards.len().to_string(),
                chrome.dim,
                col_clip,
            );
        }

        // Cards area.
        let body_clip = Rect::new(
            col_rect.x,
            head.bottom(),
            col_rect.w,
            (col_rect.bottom() - head.bottom() - COL_PAD).max(0.0),
        )
        .intersect(rect);
        let scroll_y = app.agents.board.col_scroll[ci].round();
        let mut y = head.bottom() + 2.0 - scroll_y;
        let inner_x = col_rect.x + COL_PAD;
        let inner_w = (col_rect.w - 2.0 * COL_PAD).max(0.0);
        let mut content_h = 2.0_f32;
        let mut slot_idx = 0usize;

        for card in &cards {
            let is_dragged = dragging_id.as_deref() == Some(card.id.as_str());
            if drag_over == Some((col, slot_idx)) && !is_dragged {
                draw_drop_bar(frame, inner_x, y - 3.0, inner_w, app.palette.accent, body_clip);
            }
            let h = draw_card_tile(
                app,
                frame,
                Rect::new(inner_x, y, inner_w, 0.0),
                body_clip,
                chrome,
                colors,
                card,
                &reg,
                connected,
                is_dragged,
            );
            app.agents
                .board
                .card_rects
                .insert(card.id.clone(), Rect::new(inner_x, y, inner_w, h));
            y += h + CARD_GAP;
            content_h += h + CARD_GAP;
            if !is_dragged {
                slot_idx += 1;
            }
        }
        if drag_over == Some((col, slot_idx)) {
            draw_drop_bar(frame, inner_x, y - 3.0, inner_w, app.palette.accent, body_clip);
        }
        if col == Column::Todo {
            let ch = draw_inline_composer(
                app,
                frame,
                Rect::new(inner_x, y, inner_w, 0.0),
                body_clip,
                chrome,
            );
            content_h += ch + CARD_GAP;
        }
        app.agents.board.col_content_h[ci] = content_h + 10.0;
    }
}

fn draw_drop_bar(frame: &mut Frame<'_>, x: f32, y: f32, w: f32, accent: Color, clip: Rect) {
    let bar = Rect::new(x + 2.0, y, (w - 4.0).max(0.0), 2.5);
    frame.rect_clipped(bar, 1.25, accent, clip);
}

#[allow(clippy::too_many_arguments)]
fn draw_card_tile(
    app: &mut App,
    frame: &mut Frame<'_>,
    pos: Rect,
    clip: Rect,
    chrome: &WorkbenchChrome,
    colors: &AgentColors,
    card: &Card,
    reg: &winc_agent::Registry,
    connected: bool,
    is_dragged: bool,
) -> f32 {
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let inner_w = (pos.w - 2.0 * CARD_PAD_X).max(1.0);
    let title_lines = wrap_two_lines(frame, ui_font, &card.title, inner_w);
    let title_line_h = 18.0;

    let preview = card
        .error
        .as_deref()
        .map(|e| (e, colors.err))
        .or_else(|| {
            card.last_reply
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| (s, chrome.dim))
        })
        .or_else(|| {
            (!card.body.trim().is_empty()).then_some((card.body.as_str(), chrome.dim))
        });
    let preview_line = preview.map(|(txt, col)| {
        let single = txt.lines().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        (truncate_text(frame, small_font, &single, inner_w), col)
    });

    let live = card_live_status(card, reg, connected);
    let needs = card_needs_you(card, reg, connected);
    let has_footer =
        live.is_some() || card.issue.is_some() || card.column != Column::Done || card.chat.is_some();

    let h = CARD_PAD_Y
        + title_lines.len() as f32 * title_line_h
        + if preview_line.is_some() { 18.0 } else { 0.0 }
        + if has_footer { 26.0 } else { 0.0 }
        + CARD_PAD_Y;
    let rect = Rect::new(pos.x, pos.y, pos.w, h);
    if rect.intersect(clip).h <= 0.0 {
        return h;
    }

    let bg = if app.palette.dark {
        Color::hex(0xFFFFFF).alpha(0.055)
    } else {
        Color::hex(0xFFFFFF).alpha(0.92)
    };
    let border = if needs {
        chrome.need_dot.alpha(0.55)
    } else {
        chrome.line
    };
    let alpha = if is_dragged { 0.35 } else { 1.0 };
    frame.with_opacity(alpha, |frame| {
        frame.rect_clipped(rect, CARD_RADIUS, bg, clip);
        draw_rounded_border(frame, rect, CARD_RADIUS, border, clip);
        // Whole card hit registered BEFORE action buttons so buttons take priority.
        let hovered = hit_btn(app, rect, BoardPart::CardOpen(card.id.clone()));
        if hovered && !is_dragged {
            frame.rect_clipped(rect, CARD_RADIUS, chrome.wash, clip);
        }

        let mut cy = rect.y + CARD_PAD_Y;
        for line in &title_lines {
            let line_rect = Rect::new(rect.x + CARD_PAD_X, cy, inner_w, title_line_h);
            frame.text(
                ui_font,
                (line_rect.x, ui_baseline(app, line_rect, app.fonts.ui)),
                line,
                chrome.ink,
                clip,
            );
            cy += title_line_h;
        }
        if let Some((text, col)) = &preview_line {
            cy += 2.0;
            let preview_rect = Rect::new(rect.x + CARD_PAD_X, cy, inner_w, 16.0);
            frame.text(
                small_font,
                (preview_rect.x, ui_baseline(app, preview_rect, app.fonts.ui_small)),
                text,
                *col,
                clip,
            );
        }
        if has_footer {
            let fy = rect.bottom() - CARD_PAD_Y - 18.0;
            let mut lx = rect.x + CARD_PAD_X;
            if let Some((status, _)) = live {
                let (dot_col, label) = match status {
                    CardLiveStatus::Working => (colors.run, t!("agents-boards-status-working")),
                    CardLiveStatus::Blocked => (chrome.need_dot, t!("agents-boards-status-blocked")),
                    CardLiveStatus::Done | CardLiveStatus::Idle => {
                        (colors.ok, t!("agents-boards-status-done"))
                    }
                    CardLiveStatus::Error => (colors.err, t!("agents-state-error")),
                    CardLiveStatus::Gone => (chrome.dim, t!("agents-boards-status-gone")),
                    CardLiveStatus::Unknown => (chrome.dim, t!("agents-boards-status-unknown")),
                };
                let dot = Rect::new(lx, fy + 6.0, 6.5, 6.5);
                if status == CardLiveStatus::Gone {
                    frame.stroke_rounded(dot, 3.25, StrokeStyle::new(1.0), dot_col, clip);
                } else {
                    frame.rect_clipped(dot, 3.25, dot_col, clip);
                }
                lx += 11.0;
                lx = ui_text_small(
                    frame,
                    app,
                    lx,
                    Rect::new(lx, fy, 120.0, 18.0),
                    label,
                    if needs { chrome.need } else { chrome.mute },
                    clip,
                ) + 6.0;
            }
            if let Some(issue) = &card.issue {
                let num = format!("#{}", issue.number);
                ui_text_small(
                    frame,
                    app,
                    lx,
                    Rect::new(lx, fy, 60.0, 18.0),
                    &num,
                    chrome.dim,
                    clip,
                );
            }

            // Contextual right-aligned action pills.
            let mut rx = rect.right() - CARD_PAD_X;
            if card.column == Column::Review {
                rx = draw_mini_pill(
                    app,
                    frame,
                    rx,
                    fy,
                    t!("agents-boards-card-done"),
                    BoardPart::CardDone(card.id.clone()),
                    chrome,
                    clip,
                ) - 4.0;
                rx = draw_mini_pill(
                    app,
                    frame,
                    rx,
                    fy,
                    t!("agents-boards-card-send-back"),
                    BoardPart::CardSendBack(card.id.clone()),
                    chrome,
                    clip,
                ) - 4.0;
            }
            if card.chat.is_some() {
                let _ = draw_mini_pill(
                    app,
                    frame,
                    rx,
                    fy,
                    t!("agents-boards-card-chat"),
                    BoardPart::CardOpenChat(card.id.clone()),
                    chrome,
                    clip,
                );
            } else if card.column == Column::Todo {
                let _ = draw_mini_pill(
                    app,
                    frame,
                    rx,
                    fy,
                    t!("agents-boards-card-run"),
                    BoardPart::CardRun(card.id.clone()),
                    chrome,
                    clip,
                );
            }
        }
    });
    h
}

#[allow(clippy::too_many_arguments)]
fn draw_mini_pill(
    app: &mut App,
    frame: &mut Frame<'_>,
    right_x: f32,
    y: f32,
    label: &str,
    part: BoardPart,
    chrome: &WorkbenchChrome,
    clip: Rect,
) -> f32 {
    let font = Font::ui(app.fonts.ui_small);
    let w = frame.measure(font, label) + 12.0;
    let r = Rect::new(right_x - w, y, w, 19.0);
    let hov = hit_btn(app, r, part);
    frame.rect_clipped(r, 5.0, if hov { chrome.wash2 } else { chrome.wash }, clip);
    ui_text_small(
        frame,
        app,
        r.x + 6.0,
        r,
        label,
        if hov { chrome.ink } else { chrome.mute },
        clip,
    );
    r.x
}

fn draw_inline_composer(
    app: &mut App,
    frame: &mut Frame<'_>,
    pos: Rect,
    clip: Rect,
    chrome: &WorkbenchChrome,
) -> f32 {
    if !app.agents.board.adding {
        let r = Rect::new(pos.x, pos.y, pos.w, 30.0);
        if r.intersect(clip).h > 0.0 {
            let hov = hit_btn(app, r, BoardPart::AddCardOpen);
            if hov {
                frame.rect_clipped(r, 7.0, chrome.wash2, clip);
            }
            let fg = if hov { chrome.ink } else { chrome.mute };
            icons::plus(frame, (r.x + 12.0, r.y + r.h / 2.0), 10.0, fg, clip);
            ui_text(frame, app, r.x + 24.0, r, t!("agents-boards-add-card"), fg, clip);
        }
        return 30.0;
    }

    let box_h = 154.0;
    let r = Rect::new(pos.x, pos.y, pos.w, box_h);
    let bg = if app.palette.dark {
        Color::hex(0xFFFFFF).alpha(0.065)
    } else {
        Color::hex(0xFFFFFF)
    };
    frame.rect_clipped(r, CARD_RADIUS, bg, clip);
    draw_rounded_border(frame, r, CARD_RADIUS, chrome.sel_border, clip);
    let ix = r.x + 8.0;
    let iw = (r.w - 16.0).max(0.0);

    let title_box = Rect::new(ix, r.y + 8.0, iw, 28.0);
    let focused_board = app.focus == Focus::AgentBoard
        && app.agents.board.dialog.is_none()
        && app.agents.board.detail.is_none();
    draw_text_box(
        app,
        frame,
        title_box,
        clip,
        chrome,
        t!("agents-boards-card-title"),
        BoardPart::AddCardTitleField,
        BoardField::AddTitle,
        focused_board && app.agents.board.add_focus == BoardField::AddTitle,
        |a| &mut a.agents.board.add_title,
    );

    let body_box = Rect::new(ix, title_box.bottom() + 6.0, iw, 46.0);
    draw_text_box(
        app,
        frame,
        body_box,
        clip,
        chrome,
        t!("agents-boards-card-body"),
        BoardPart::AddCardBodyField,
        BoardField::AddBody,
        focused_board && app.agents.board.add_focus == BoardField::AddBody,
        |a| &mut a.agents.board.add_body,
    );

    let sel_agent = app.agents.board.add_agent.clone();
    draw_agent_chips(
        app,
        frame,
        ix,
        body_box.bottom() + 6.0,
        iw,
        chrome,
        clip,
        sel_agent.as_deref(),
        BoardPart::AddCardAgent,
    );

    let btn_y = body_box.bottom() + 34.0;
    let add_lbl = t!("agents-boards-add-card");
    let aw = frame.measure(Font::ui(app.fonts.ui_small), add_lbl) + 18.0;
    let add_btn = Rect::new(ix, btn_y, aw, 24.0);
    let ahov = hit_btn(app, add_btn, BoardPart::AddCardSubmit);
    let fill = if ahov {
        app.palette.accent.mix(Color::hex(0xFFFFFF), 0.1)
    } else {
        app.palette.accent
    };
    frame.rect_clipped(add_btn, 6.0, fill, clip);
    ui_text_small(
        frame,
        app,
        add_btn.x + 9.0,
        add_btn,
        add_lbl,
        Color::hex(0xFFFFFF),
        clip,
    );

    let cancel_lbl = t!("common-cancel");
    let cw = frame.measure(Font::ui(app.fonts.ui_small), cancel_lbl) + 14.0;
    let cancel_btn = Rect::new(add_btn.right() + 6.0, btn_y, cw, 24.0);
    let chov = hit_btn(app, cancel_btn, BoardPart::AddCardCancel);
    if chov {
        frame.rect_clipped(cancel_btn, 6.0, chrome.wash2, clip);
    }
    ui_text_small(
        frame,
        app,
        cancel_btn.x + 7.0,
        cancel_btn,
        cancel_lbl,
        chrome.mute,
        clip,
    );
    box_h
}

fn draw_drag_ghost(
    app: &App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: &WorkbenchChrome,
) {
    let Some(cid) = app.board_dragging_card() else {
        return;
    };
    let Some(title) = app.agents_hub().borrow().boards.card(cid).map(|c| c.title.clone()) else {
        return;
    };
    let (mx, my) = app.agents.board.drag_cursor;
    let ghost = Rect::new(mx - 100.0, my - 18.0, 210.0, 38.0);
    frame.with_opacity(0.92, |frame| {
        frame.rect_clipped(ghost, CARD_RADIUS, app.palette.editor_bg, area);
        draw_rounded_border(frame, ghost, CARD_RADIUS, app.palette.accent, area);
        let font = Font::ui(app.fonts.ui);
        let shown = truncate_text(frame, font, &title, ghost.w - 20.0);
        ui_text(frame, app, ghost.x + 10.0, ghost, &shown, chrome.ink, area);
    });
}

fn draw_switcher(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: &WorkbenchChrome,
    boards: &[Board],
) {
    let anchor = app.agents.board.switcher_anchor;
    let w = 230.0_f32;
    let row_h = 30.0_f32;
    let h = (boards.len() + 1) as f32 * row_h + 14.0;
    let pop = Rect::new(
        anchor.x.min(area.right() - w - 8.0).max(area.x + 8.0),
        anchor.bottom() + 4.0,
        w,
        h,
    );
    let bg = app.palette.editor_bg;
    let covered = frame.covered(pop, 9.0);
    frame.shadow(pop, 9.0, 14.0, 5.0, chrome.card_shadow, Some(covered));
    frame.rect_clipped(pop, 9.0, bg, area);
    draw_rounded_border(frame, pop, 9.0, chrome.sel_border, area);

    let selected = app.agents.board.selected_board.clone();
    let mut y = pop.y + 6.0;
    for b in boards {
        let row = Rect::new(pop.x + 5.0, y, pop.w - 10.0, row_h);
        let hov = hit_btn(app, row, BoardPart::SelectBoard(b.id.clone()));
        let active = selected.as_deref() == Some(b.id.as_str());
        if hov || active {
            frame.rect_clipped(row, 6.0, if hov { chrome.wash2 } else { chrome.wash }, pop);
        }
        let shown = truncate_text(frame, Font::ui(app.fonts.ui), &b.name, row.w - 30.0);
        ui_text(frame, app, row.x + 10.0, row, &shown, chrome.ink, pop);
        if active {
            let dot = Rect::new(row.right() - 14.0, row.y + (row.h - 6.0) / 2.0, 6.0, 6.0);
            frame.rect_clipped(dot, 3.0, app.palette.accent, pop);
        }
        y += row_h;
    }
    let sep = Rect::new(pop.x + 8.0, y + 1.0, pop.w - 16.0, 1.0);
    frame.rect_clipped(sep, 0.0, chrome.line, pop);
    y += 4.0;
    let new_row = Rect::new(pop.x + 5.0, y, pop.w - 10.0, row_h);
    let nhov = hit_btn(app, new_row, BoardPart::NewBoard);
    if nhov {
        frame.rect_clipped(new_row, 6.0, chrome.wash2, pop);
    }
    icons::plus(frame, (new_row.x + 13.0, new_row.y + new_row.h / 2.0), 10.0, chrome.mute, pop);
    ui_text(frame, app, new_row.x + 26.0, new_row, t!("agents-boards-new"), chrome.ink, pop);
}

fn draw_detail_modal(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: &WorkbenchChrome,
    colors: &AgentColors,
    det: &mut CardDetailForm,
) {
    let Some(card) = app.agents_hub().borrow().boards.card(&det.card_id).cloned() else {
        return;
    };
    // Backdrop dims board and closes modal on click.
    frame.rect_clipped(area, 0.0, Color::hex(0x000000).alpha(0.35), area);
    let _ = hit_btn(app, area, BoardPart::DetailClose);

    let mw = (area.w - 48.0).clamp(320.0, 560.0);
    let mh = (area.h - 48.0).clamp(300.0, 600.0);
    let modal = Rect::new(area.x + (area.w - mw) / 2.0, area.y + (area.h - mh) / 2.0, mw, mh);
    let covered = frame.covered(modal, 12.0);
    frame.shadow(modal, 12.0, 20.0, 8.0, chrome.card_shadow, Some(covered));
    frame.rect_clipped(modal, 12.0, app.palette.editor_bg, area);
    draw_rounded_border(frame, modal, 12.0, chrome.sel_border, area);
    let _ = hit_btn(app, modal, BoardPart::ModalSurface);

    let ix = modal.x + 18.0;
    let iw = modal.w - 36.0;
    let mut y = modal.y + 16.0;

    // Column pills row + Close.
    let mut px = ix;
    for col in Column::ALL {
        let lbl = col_title(col);
        let pw = frame.measure(Font::ui(app.fonts.ui_small), lbl) + 16.0;
        let pr = Rect::new(px, y, pw, 24.0);
        let active = card.column == col;
        let hov = hit_btn(app, pr, BoardPart::DetailMove(col));
        let fill = if active {
            app.palette.accent.alpha(0.22)
        } else if hov {
            chrome.wash2
        } else {
            chrome.wash
        };
        frame.rect_clipped(pr, 6.0, fill, modal);
        ui_text_small(
            frame,
            app,
            pr.x + 8.0,
            pr,
            lbl,
            if active { app.palette.accent } else { chrome.mute },
            modal,
        );
        px += pw + 6.0;
    }
    let close_r = Rect::new(modal.right() - 40.0, y, 24.0, 24.0);
    if hit_btn(app, close_r, BoardPart::DetailClose) {
        frame.rect_clipped(close_r, 6.0, chrome.wash2, modal);
    }
    icons::close(frame, center(close_r), 10.0, chrome.mute, modal);
    y += 34.0;

    let focused = app.focus == Focus::AgentBoard;
    draw_direct_field(
        app,
        frame,
        Rect::new(ix, y, iw, 30.0),
        modal,
        chrome,
        t!("agents-boards-card-title"),
        BoardPart::DetailTitleField,
        &mut det.title,
        focused && det.focus == BoardField::DetailTitle,
        false,
    );
    y += 38.0;

    draw_direct_field(
        app,
        frame,
        Rect::new(ix, y, iw, 82.0),
        modal,
        chrome,
        t!("agents-boards-card-body"),
        BoardPart::DetailBodyField,
        &mut det.body,
        focused && det.focus == BoardField::DetailBody,
        true,
    );
    y += 90.0;

    draw_agent_chips(
        app,
        frame,
        ix,
        y,
        iw,
        chrome,
        modal,
        det.agent.as_deref(),
        BoardPart::DetailAgent,
    );
    y += 28.0;

    // Follow-up input + Send button.
    let send_lbl = t!("agents-boards-card-send");
    let sw = frame.measure(Font::ui(app.fonts.ui_small), send_lbl) + 20.0;
    let fu_rect = Rect::new(ix, y, (iw - sw - 8.0).max(80.0), 30.0);
    draw_direct_field(
        app,
        frame,
        fu_rect,
        modal,
        chrome,
        t!("agents-boards-card-followup"),
        BoardPart::DetailFollowupField,
        &mut det.followup,
        focused && det.focus == BoardField::DetailFollowup,
        false,
    );
    let send_btn = Rect::new(fu_rect.right() + 8.0, y, sw, 30.0);
    let shov = hit_btn(app, send_btn, BoardPart::DetailSendFollowup);
    frame.rect_clipped(
        send_btn,
        7.0,
        if shov {
            app.palette.accent.mix(Color::hex(0xFFFFFF), 0.1)
        } else {
            app.palette.accent
        },
        modal,
    );
    ui_text_small(frame, app, send_btn.x + 10.0, send_btn, send_lbl, Color::hex(0xFFFFFF), modal);
    y += 40.0;

    // Scrollable reply + history region.
    let footer_h = 46.0;
    let view = Rect::new(ix, y, iw, (modal.bottom() - footer_h - y).max(0.0));
    det.view_rect = view;
    let mut cy = view.y - det.scroll;
    let mut ch = 0.0_f32;
    if let Some(reply) = card.last_reply.as_deref().filter(|s| !s.trim().is_empty()) {
        ui_text_small(frame, app, ix, Rect::new(ix, cy, iw, 18.0), t!("agents-boards-card-reply"), chrome.mute, view);
        cy += 20.0;
        ch += 20.0;
        let line = truncate_text(frame, Font::ui(app.fonts.ui_small), reply, iw);
        ui_text_small(frame, app, ix, Rect::new(ix, cy, iw, 20.0), &line, chrome.ink, view);
        cy += 26.0;
        ch += 26.0;
    }
    if !card.history.is_empty() {
        ui_text_small(frame, app, ix, Rect::new(ix, cy, iw, 18.0), t!("agents-boards-card-history"), chrome.mute, view);
        cy += 20.0;
        ch += 20.0;
        for ev in card.history.iter().rev().take(12) {
            let kind = match ev.kind {
                CardEventKind::Created => t!("agents-boards-hist-created"),
                CardEventKind::Moved => t!("agents-boards-hist-moved"),
                CardEventKind::Started => t!("agents-boards-hist-started"),
                CardEventKind::Sent => t!("agents-boards-hist-sent"),
                CardEventKind::Error => t!("agents-boards-hist-error"),
            };
            let note = ev.note.as_deref().unwrap_or("");
            let line = if note.is_empty() {
                kind.to_owned()
            } else {
                format!("{kind} · {note}")
            };
            let shown = truncate_text(frame, Font::ui(app.fonts.ui_small), &line, iw);
            let col = if ev.kind == CardEventKind::Error { colors.err } else { chrome.dim };
            ui_text_small(frame, app, ix, Rect::new(ix, cy, iw, 18.0), &shown, col, view);
            cy += 19.0;
            ch += 19.0;
        }
    }
    det.content_h = ch;

    // Modal footer: Delete (left), Chat/Run + Save (right).
    let fy = modal.bottom() - footer_h + 8.0;
    let del_lbl = t!("agents-boards-card-delete");
    let dw = frame.measure(Font::ui(app.fonts.ui_small), del_lbl) + 18.0;
    let del_btn = Rect::new(ix, fy, dw, 28.0);
    if hit_btn(app, del_btn, BoardPart::DetailDelete) {
        frame.rect_clipped(del_btn, 7.0, colors.err.alpha(0.14), modal);
    }
    ui_text_small(frame, app, del_btn.x + 9.0, del_btn, del_lbl, colors.err, modal);

    let mut rx = modal.right() - 18.0;
    let save_lbl = t!("agents-boards-card-save");
    let savw = frame.measure(Font::ui(app.fonts.ui_small), save_lbl) + 22.0;
    let save_btn = Rect::new(rx - savw, fy, savw, 28.0);
    let sav_hov = hit_btn(app, save_btn, BoardPart::DetailSave);
    frame.rect_clipped(
        save_btn,
        7.0,
        if sav_hov {
            app.palette.accent.mix(Color::hex(0xFFFFFF), 0.1)
        } else {
            app.palette.accent
        },
        modal,
    );
    ui_text_small(frame, app, save_btn.x + 11.0, save_btn, save_lbl, Color::hex(0xFFFFFF), modal);
    rx = save_btn.x - 8.0;

    let (act_lbl, act_part) = if card.chat.is_some() {
        (t!("agents-boards-card-chat"), BoardPart::DetailOpenChat)
    } else {
        (t!("agents-boards-card-run"), BoardPart::DetailRun)
    };
    let aw = frame.measure(Font::ui(app.fonts.ui_small), act_lbl) + 20.0;
    let act_btn = Rect::new(rx - aw, fy, aw, 28.0);
    let ahov = hit_btn(app, act_btn, act_part);
    frame.rect_clipped(act_btn, 7.0, if ahov { chrome.wash2 } else { chrome.wash }, modal);
    ui_text_small(frame, app, act_btn.x + 10.0, act_btn, act_lbl, chrome.ink, modal);
}

fn draw_board_dialog(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: &WorkbenchChrome,
    colors: &AgentColors,
    dlg: &mut BoardDialogForm,
) {
    frame.rect_clipped(area, 0.0, Color::hex(0x000000).alpha(0.35), area);
    let _ = hit_btn(app, area, BoardPart::DialogClose);

    let mw = (area.w - 48.0).clamp(320.0, 460.0);
    let mh = if dlg.sync_issues { 416.0 } else { 372.0 };
    let modal = Rect::new(area.x + (area.w - mw) / 2.0, area.y + (area.h - mh) / 2.0, mw, mh);
    let covered = frame.covered(modal, 12.0);
    frame.shadow(modal, 12.0, 20.0, 8.0, chrome.card_shadow, Some(covered));
    frame.rect_clipped(modal, 12.0, app.palette.editor_bg, area);
    draw_rounded_border(frame, modal, 12.0, chrome.sel_border, area);
    let _ = hit_btn(app, modal, BoardPart::ModalSurface);

    let ix = modal.x + 20.0;
    let iw = modal.w - 40.0;
    let mut y = modal.y + 16.0;

    let heading = if dlg.is_new {
        t!("agents-boards-new")
    } else {
        t!("agents-boards-settings")
    };
    let hfont = Font::ui(app.fonts.ui + 1.0).weight(FontWeight::SEMIBOLD);
    let head_rect = Rect::new(ix, y, iw, 24.0);
    frame.text(
        hfont,
        (ix, ui_baseline(app, head_rect, app.fonts.ui + 1.0)),
        heading,
        chrome.ink,
        modal,
    );
    let close_r = Rect::new(modal.right() - 40.0, y, 24.0, 24.0);
    if hit_btn(app, close_r, BoardPart::DialogClose) {
        frame.rect_clipped(close_r, 6.0, chrome.wash2, modal);
    }
    icons::close(frame, center(close_r), 10.0, chrome.mute, modal);
    y += 34.0;

    let focused = app.focus == Focus::AgentBoard;
    ui_text_small(frame, app, ix, Rect::new(ix, y, iw, 16.0), t!("agents-boards-board-name"), chrome.mute, modal);
    y += 18.0;
    draw_direct_field(
        app,
        frame,
        Rect::new(ix, y, iw, 30.0),
        modal,
        chrome,
        t!("agents-boards-board-name"),
        BoardPart::DialogNameField,
        &mut dlg.name,
        focused && dlg.focus == BoardField::DialogName,
        false,
    );
    y += 38.0;

    ui_text_small(
        frame,
        app,
        ix,
        Rect::new(ix, y, iw, 16.0),
        t!("agents-boards-board-agent"),
        chrome.mute,
        modal,
    );
    y += 18.0;
    draw_agent_chips(
        app,
        frame,
        ix,
        y,
        iw,
        chrome,
        modal,
        dlg.agent.as_deref(),
        BoardPart::DialogAgent,
    );
    y += 28.0;

    // Auto-run toggle + parallel stepper.
    y = draw_toggle_row(
        app,
        frame,
        Rect::new(ix, y, iw, 28.0),
        modal,
        chrome,
        t!("agents-boards-auto-run"),
        dlg.auto_run,
        BoardPart::DialogToggleAutoRun,
    );
    if dlg.auto_run {
        let lbl = t!("agents-boards-parallel");
        ui_text_small(frame, app, ix + 12.0, Rect::new(ix, y, iw, 24.0), lbl, chrome.mute, modal);
        let plus_r = Rect::new(modal.right() - 20.0 - 24.0, y, 24.0, 24.0);
        let val_r = Rect::new(plus_r.x - 32.0, y, 30.0, 24.0);
        let minus_r = Rect::new(val_r.x - 26.0, y, 24.0, 24.0);
        if hit_btn(app, minus_r, BoardPart::DialogParallelStep(-1)) {
            frame.rect_clipped(minus_r, 5.0, chrome.wash2, modal);
        }
        draw_rounded_border(frame, minus_r, 5.0, chrome.line, modal);
        ui_text_small(frame, app, minus_r.x + 8.0, minus_r, "−", chrome.ink, modal);
        let vs = dlg.parallel.to_string();
        let vw = frame.measure(Font::ui(app.fonts.ui_small), &vs);
        ui_text_small(frame, app, val_r.x + (val_r.w - vw) / 2.0, val_r, &vs, chrome.ink, modal);
        if hit_btn(app, plus_r, BoardPart::DialogParallelStep(1)) {
            frame.rect_clipped(plus_r, 5.0, chrome.wash2, modal);
        }
        draw_rounded_border(frame, plus_r, 5.0, chrome.line, modal);
        ui_text_small(frame, app, plus_r.x + 8.0, plus_r, "+", chrome.ink, modal);
        y += 30.0;
    }

    y = draw_toggle_row(
        app,
        frame,
        Rect::new(ix, y, iw, 28.0),
        modal,
        chrome,
        t!("agents-boards-store-project"),
        dlg.store_in_project,
        BoardPart::DialogToggleProject,
    );
    y = draw_toggle_row(
        app,
        frame,
        Rect::new(ix, y, iw, 28.0),
        modal,
        chrome,
        t!("agents-boards-sync-issues"),
        dlg.sync_issues,
        BoardPart::DialogToggleIssues,
    );
    if dlg.sync_issues {
        draw_direct_field(
            app,
            frame,
            Rect::new(ix, y + 2.0, iw, 28.0),
            modal,
            chrome,
            t!("agents-boards-sync-issues-label"),
            BoardPart::DialogLabelField,
            &mut dlg.issue_label,
            focused && dlg.focus == BoardField::DialogLabel,
            false,
        );
        y += 36.0;
        y = draw_toggle_row(
            app,
            frame,
            Rect::new(ix, y, iw, 26.0),
            modal,
            chrome,
            t!("agents-boards-sync-issues-close"),
            dlg.close_issues,
            BoardPart::DialogToggleCloseIssues,
        );
    }

    if let Some(err) = &dlg.error {
        let shown = truncate_text(frame, Font::ui(app.fonts.ui_small), err, iw);
        ui_text_small(frame, app, ix, Rect::new(ix, y + 2.0, iw, 20.0), &shown, colors.err, modal);
    }

    // Footer buttons.
    let fy = modal.bottom() - 44.0;
    if !dlg.is_new {
        let del_lbl = t!("agents-boards-board-delete");
        let dw = frame.measure(Font::ui(app.fonts.ui_small), del_lbl) + 18.0;
        let del_btn = Rect::new(ix, fy, dw, 28.0);
        if hit_btn(app, del_btn, BoardPart::DialogDelete) {
            frame.rect_clipped(del_btn, 7.0, colors.err.alpha(0.14), modal);
        }
        ui_text_small(frame, app, del_btn.x + 9.0, del_btn, del_lbl, colors.err, modal);
    }
    let save_lbl = if dlg.is_new {
        t!("agents-boards-board-create")
    } else {
        t!("agents-boards-board-save")
    };
    let sw = frame.measure(Font::ui(app.fonts.ui_small), save_lbl) + 24.0;
    let save_btn = Rect::new(modal.right() - 20.0 - sw, fy, sw, 28.0);
    let shov = hit_btn(app, save_btn, BoardPart::DialogSave);
    frame.rect_clipped(
        save_btn,
        7.0,
        if shov {
            app.palette.accent.mix(Color::hex(0xFFFFFF), 0.1)
        } else {
            app.palette.accent
        },
        modal,
    );
    ui_text_small(frame, app, save_btn.x + 12.0, save_btn, save_lbl, Color::hex(0xFFFFFF), modal);
}

#[allow(clippy::too_many_arguments)]
fn draw_agent_chips(
    app: &mut App,
    frame: &mut Frame<'_>,
    x0: f32,
    y: f32,
    max_w: f32,
    chrome: &WorkbenchChrome,
    clip: Rect,
    selected: Option<&str>,
    make_part: impl Fn(Option<String>) -> BoardPart,
) {
    let options: &[(Option<&str>, &str)] = &[
        (None, t!("agents-boards-card-agent-default")),
        (Some("claude"), "claude"),
        (Some("codex"), "codex"),
        (Some("pi"), "pi"),
        (Some("antigravity"), "agy"),
    ];
    let font = Font::ui(app.fonts.ui_small);
    let mut x = x0;
    for &(val, label) in options {
        let w = frame.measure(font, label) + 12.0;
        if x + w > x0 + max_w + 1.0 && x > x0 {
            break;
        }
        let rect = Rect::new(x, y, w, 21.0);
        let active = selected == val;
        let hov = hit_btn(app, rect, make_part(val.map(str::to_owned)));
        let fill = if active {
            app.palette.accent.alpha(0.22)
        } else if hov {
            chrome.wash2
        } else {
            chrome.wash
        };
        frame.rect_clipped(rect, 5.0, fill, clip);
        ui_text_small(
            frame,
            app,
            rect.x + 6.0,
            rect,
            label,
            if active { app.palette.accent } else { chrome.mute },
            clip,
        );
        x = rect.right() + 4.0;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    chrome: &WorkbenchChrome,
    label: &str,
    on: bool,
    part: BoardPart,
) -> f32 {
    let hov = hit_btn(app, rect, part);
    if hov {
        frame.rect_clipped(rect, 6.0, chrome.wash, clip);
    }
    ui_text_small(frame, app, rect.x + 4.0, rect, label, chrome.ink, clip);
    let track = Rect::new(rect.right() - 34.0, rect.y + (rect.h - 18.0) / 2.0, 32.0, 18.0);
    crate::view::controls::switch(frame, &app.palette, track, if on { 1.0 } else { 0.0 }, clip);
    rect.bottom() + 4.0
}

#[allow(clippy::too_many_arguments)]
fn draw_text_box(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    chrome: &WorkbenchChrome,
    placeholder: &str,
    part: BoardPart,
    which: BoardField,
    focused: bool,
    field: impl FnOnce(&mut App) -> &mut TextField,
) {
    let _ = hit_btn(app, rect, part.clone());
    let bg = if app.palette.dark {
        Color::hex(0x000000).alpha(0.22)
    } else {
        Color::hex(0x141822).alpha(0.03)
    };
    frame.rect_clipped(rect, 6.0, bg, clip);
    let border = if focused {
        app.palette.accent.alpha(0.75)
    } else {
        chrome.line
    };
    draw_rounded_border(frame, rect, 6.0, border, clip);
    let inner = rect.inset(8.0, 5.0);
    let mut tmp = std::mem::take(field(app));
    if which == BoardField::AddBody {
        let wrap = fields::wrap_ui_area(app, frame, inner.w.max(1.0), &mut tmp, focused);
        fields::draw_ui_area(app, frame, inner, &mut tmp, wrap, placeholder, focused);
    } else {
        fields::draw_form_field(app, frame, inner, &mut tmp, placeholder, focused);
    }
    let slot = match part {
        BoardPart::AddCardBodyField => &mut app.agents.board.add_body,
        _ => &mut app.agents.board.add_title,
    };
    *slot = tmp;
}

#[allow(clippy::too_many_arguments)]
fn draw_direct_field(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    chrome: &WorkbenchChrome,
    placeholder: &str,
    part: BoardPart,
    field: &mut TextField,
    focused: bool,
    multiline: bool,
) {
    let _ = hit_btn(app, rect, part);
    let bg = if app.palette.dark {
        Color::hex(0x000000).alpha(0.22)
    } else {
        Color::hex(0x141822).alpha(0.03)
    };
    frame.rect_clipped(rect, 6.0, bg, clip);
    let border = if focused {
        app.palette.accent.alpha(0.75)
    } else {
        chrome.line
    };
    draw_rounded_border(frame, rect, 6.0, border, clip);
    let inner = rect.inset(8.0, 5.0);
    if multiline {
        let wrap = fields::wrap_ui_area(app, frame, inner.w.max(1.0), field, focused);
        fields::draw_ui_area(app, frame, inner, field, wrap, placeholder, focused);
    } else {
        fields::draw_form_field(app, frame, inner, field, placeholder, focused);
    }
}

fn wrap_two_lines(frame: &mut Frame<'_>, font: Font, text: &str, max_w: f32) -> Vec<String> {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return vec![String::new()];
    }
    if frame.measure(font, &clean) <= max_w {
        return vec![clean];
    }
    let mut first = String::new();
    let mut rest = String::new();
    let mut on_second = false;
    for ch in clean.chars() {
        if !on_second {
            let mut next = first.clone();
            next.push(ch);
            if !first.is_empty() && frame.measure(font, &next) > max_w {
                on_second = true;
                rest.push(ch);
            } else {
                first = next;
            }
        } else {
            rest.push(ch);
        }
    }
    let rest_clipped = truncate_text(frame, font, rest.trim(), max_w);
    if rest_clipped.is_empty() {
        vec![first]
    } else {
        vec![first, rest_clipped]
    }
}
