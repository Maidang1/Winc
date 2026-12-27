//! 看板空态：沿用侧栏键帽与连线，用四列小看板演示从派发到验收的过程。

use super::super::{board::hit_btn, draw_icon, shell::WorkbenchChrome, truncate_text};
use super::{
    ART_PAD, BRIDGE_H, DOCK_H, DOCK_PAD, KEY_GAP, KEY_RADIUS, KEY_SIZE, MAX_KEYS, advance_art,
    bump, draw_bridge, draw_dashed_rounded_rect, draw_dock, draw_mini_spinner, icon_edge, key_rect,
    smooth,
};
use crate::app::App;
use crate::app::agents::EmptyArt;
use crate::app::agents::board::BoardPart;
use crate::icons;
use crate::view::{center, ui_baseline, ui_text, ui_text_small};
use cpui_render::{Font, FontWeight, Frame, Rect, StrokeStyle};
use std::time::Instant;
use winc_i18n::t;

// 与新建看板对话框的默认 Agent 选项一致。键帽只预选，不启动会话。
const KEYS: [(&str, &str); MAX_KEYS] = [
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("antigravity", "Antigravity"),
];
const BOARD_W: f32 = 252.0;
const BOARD_H: f32 = 94.0;
const HEIGHT: f32 = DOCK_H + BRIDGE_H + BOARD_H;
const PITCH: f32 = 60.0;

pub(in crate::view::agents) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    area: Rect,
    chrome: WorkbenchChrome,
) {
    let cx = center(area).0;
    let available = area.w - 16.0;
    let title_size = app.fonts.ui + 2.0;
    let title_h = title_size + 8.0;
    let hint_h = app.fonts.ui_small + 8.0;
    let button_h = (app.fonts.ui + 16.0).max(32.0);
    let show_title = area.h >= title_h + 12.0 + button_h;
    let show_hint = area.h >= title_h + hint_h + 20.0 + button_h;
    let mut h = button_h;
    if show_title {
        h += title_h + 12.0;
    }
    if show_hint {
        h += hint_h + 4.0;
    }
    let show_art = available >= BOARD_W && area.h >= HEIGHT + 20.0 + h + 24.0;
    if show_art {
        h += HEIGHT + 20.0;
    }
    let top = (area.y + (area.h - h) * 0.44).round();
    let mut y = top;
    let mut hovered = None;
    if show_art {
        let stage = Rect::new((cx - BOARD_W / 2.0).round(), y, BOARD_W, HEIGHT);
        hovered = draw_art(app, frame, stage, chrome);
        y += HEIGHT + 20.0;
    } else {
        app.agents.board.empty_art.previous = None;
    }

    if show_title {
        let row = Rect::new(area.x, y, area.w, title_h);
        let font = Font::ui(title_size).weight(FontWeight::SEMIBOLD);
        let title = truncate_text(frame, font, t!("agents-boards-empty-title"), available);
        let x = cx - frame.measure(font, &title) / 2.0;
        frame.text(
            font,
            (x, ui_baseline(app, row, title_size)),
            &title,
            chrome.ink,
            area,
        );
        y += title_h + 4.0;
    }
    if show_hint {
        let hint = match hovered {
            Some(i) => t!("agents-boards-empty-agent", name = KEYS[i].1),
            None => t!("agents-boards-empty-desc").to_owned(),
        };
        let font = Font::ui(app.fonts.ui_small);
        let hint = truncate_text(frame, font, &hint, available);
        let x = cx - frame.measure(font, &hint) / 2.0;
        ui_text_small(
            frame,
            app,
            x,
            Rect::new(area.x, y, area.w, hint_h),
            &hint,
            chrome.mute,
            area,
        );
    }

    let font = Font::ui(app.fonts.ui);
    let label = truncate_text(frame, font, t!("agents-boards-new"), available - 44.0);
    let width = (frame.measure(font, &label) + 44.0).min(available);
    let btn = Rect::new(
        (cx - width / 2.0).round(),
        top + h - button_h,
        width,
        button_h,
    );
    let hot = hit_btn(app, btn.intersect(area), BoardPart::NewBoard);
    let ink = app.palette.text_on_accent;
    let fill = if hot {
        app.palette.accent_fill.alpha(0.85)
    } else {
        app.palette.accent_fill
    };
    frame.rect_clipped(btn, KEY_RADIUS, fill, area);
    let plus_x = if label.is_empty() { cx } else { btn.x + 17.0 };
    icons::plus(frame, (plus_x, center(btn).1), 11.0, ink, area);
    ui_text(frame, app, btn.x + 29.0, btn, &label, ink, area);
}

fn draw_art(
    app: &mut App,
    frame: &mut Frame<'_>,
    stage: Rect,
    chrome: WorkbenchChrome,
) -> Option<usize> {
    let dock_w = MAX_KEYS as f32 * (KEY_SIZE + KEY_GAP) - KEY_GAP + DOCK_PAD * 2.0;
    let dock = Rect::new(center(stage).0 - dock_w / 2.0, stage.y, dock_w, DOCK_H);
    let board = Rect::new(stage.x, dock.bottom() + BRIDGE_H, BOARD_W, BOARD_H);
    let ui = &app.agents.board;
    let covered = ui.dialog.is_some() || ui.detail.is_some() || ui.switcher_open;
    let mut hovered = None;
    if !covered {
        for (i, &(command, _)) in KEYS.iter().enumerate() {
            if hit_btn(
                app,
                key_rect(dock, i),
                BoardPart::NewBoardWithAgent(command),
            ) {
                hovered = Some(i);
            }
        }
    }
    let art = stage.inset(-ART_PAD, -ART_PAD);
    if frame.damaged(art) {
        let now = (!covered && app.can_animate_agent_art()).then(Instant::now);
        if now.is_some() {
            app.note_agent_spinner(art, app.layout.editor);
        }
        let (state, active, stem) = advance_art(
            &mut app.agents.board.empty_art,
            now,
            art,
            dock,
            MAX_KEYS,
            hovered,
        );
        let dark = app.palette.dark;
        draw_dock(
            frame,
            chrome,
            dark,
            app.metrics.scale,
            dock,
            KEYS.iter().map(|key| Some(key.0)),
            hovered,
            active,
            art,
        );
        draw_bridge(
            frame,
            chrome,
            dark,
            art.x + stem,
            board.x + 36.0,
            dock.bottom(),
            board.y,
            state.phase,
            hovered.is_some(),
            art,
        );
        draw_columns(frame, app, chrome, board, state);
    }
    hovered
}

fn draw_columns(
    frame: &mut Frame<'_>,
    app: &App,
    chrome: WorkbenchChrome,
    board: Rect,
    state: EmptyArt,
) {
    let phase = state.phase;
    // 每次滑动之间留一小段停顿，到达末列后淡出，在首列重新出现。
    let lane = smooth((phase - 0.33) / 0.13)
        + smooth((phase - 0.51) / 0.13)
        + smooth((phase - 0.70) / 0.13);
    let lift = 4.0 * lane.fract() * (1.0 - lane.fract());
    let done = smooth((lane - 2.5) * 2.0);
    let tint = app.palette.accent.mix(app.palette.git_added, done);
    let ink = chrome.dot;
    frame.rect_clipped(board, 12.0, chrome.group, board);
    draw_dashed_rounded_rect(
        frame,
        board.inset(0.5, 0.5),
        11.5,
        0.7,
        ink.alpha(0.21),
        board,
    );
    for (i, width) in [27.0, 33.0, 22.0, 29.0].into_iter().enumerate() {
        let x = board.x + 10.0 + i as f32 * PITCH;
        let active = (1.0 - (lane - i as f32).abs()).max(0.0);
        let dot = ink.alpha(0.21).mix(tint, active);
        frame.rect_clipped(
            Rect::new(x + 2.0, board.y + 11.0, 6.0, 6.0),
            3.0,
            dot,
            board,
        );
        frame.rect_clipped(
            Rect::new(x + 12.0, board.y + 12.0, width, 4.0),
            2.0,
            ink.alpha(0.15 + active * 0.18),
            board,
        );
        for row in 0..2 {
            let ghost = Rect::new(x, board.y + 24.0 + row as f32 * 32.0, 52.0, 27.0);
            frame.rect_clipped(ghost, 5.0, ink.alpha(0.05), board);
            frame.rect_clipped(
                Rect::new(x + 6.0, ghost.y + 7.0, width + 4.0, 3.5),
                1.75,
                ink.alpha(0.14),
                board,
            );
            frame.rect_clipped(
                Rect::new(x + 6.0, ghost.y + 15.0, 16.0, 3.0),
                1.5,
                ink.alpha(0.09),
                board,
            );
        }
    }

    let card = Rect::new(
        board.x + 10.0 + lane * PITCH,
        board.y + 24.0 - lift * 4.0,
        52.0,
        27.0,
    );
    frame.with_opacity(bump(phase, 0.0, 1.0, 0.09), |frame| {
        frame.rect_clipped(card, 5.0, app.palette.editor_bg.mix(tint, 0.14), board);
        frame.stroke_rounded(
            card.inset(0.5, 0.5),
            4.5,
            StrokeStyle::new(1.0),
            tint.alpha(0.6),
            board,
        );
        let cy = center(card).1;
        for (i, &(kind, _)) in KEYS.iter().enumerate() {
            let alpha = state.icon_alpha[i];
            if alpha > 0.02 {
                let edge = icon_edge(Some(kind), 13.0, 16.0);
                let icon = Rect::new(card.x + 13.0 - edge / 2.0, cy - edge / 2.0, edge, edge);
                frame.with_opacity(alpha, |frame| {
                    draw_icon(
                        frame,
                        Some(kind),
                        icon,
                        app.metrics.scale,
                        chrome.ink,
                        board,
                    )
                });
            }
        }
        let at = (card.right() - 12.0, cy);
        draw_mini_spinner(frame, tint, at, (4.5, 1.4), state.spin, 1.0 - done, board);
        if done > 0.0 {
            icons::check(frame, at, 11.0, tint.alpha(done), board);
        }
    });
}
