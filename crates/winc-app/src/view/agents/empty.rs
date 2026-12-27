//! Agent 列表空态：上方凹槽键帽通过可滑移连接桥驱动下方幽灵派发树。
//!
//! 全部图形均由 `cpui_render` 原生图元与已有图标缓存绘制，动画复用
//! [`App::can_animate_agent_art`] 与 [`App::note_agent_spinner`] 的局部重绘预算。

pub(super) mod board;

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::time::Instant;

use cpui_render::{Color, Font, Frame, Rect, Stroke, StrokeStyle};
use winc_i18n::t;

use super::{draw_icon, shell::WorkbenchChrome, truncate_text};
use crate::app::agents::{AgentScope, AgentTarget, EmptyArt};
use crate::app::{App, Hover};

const MAX_KEYS: usize = 3;
const KEY_SIZE: f32 = 40.0;
const KEY_GAP: f32 = 6.0;
const DOCK_PAD: f32 = 5.0;
const KEY_RADIUS: f32 = 9.0;
const DOCK_RADIUS: f32 = 13.0;
const DOCK_H: f32 = KEY_SIZE + DOCK_PAD * 2.0;
const BRIDGE_H: f32 = 24.0;
const TREE_H: f32 = 90.0;
const STAGE_H: f32 = DOCK_H + BRIDGE_H + TREE_H;
const ART_PAD: f32 = 2.0;

const CYCLE_PERIOD: f32 = 3.6;
const SPIN_PERIOD: f32 = 1.4;

/// 键帽对应的启动项；未探测到真实命令时 `command` 为空，点击退回打开启动菜单。
struct DockKey {
    label: String,
    command: String,
    icon: Option<&'static str>,
}

/// 解析空态上方键帽要显示的最多 3 个入口。
fn dock_keys(app: &App) -> Vec<DockKey> {
    if app.agents.active_remote.is_some() || matches!(app.agents.scope, AgentScope::Machine(_)) {
        return vec![
            DockKey {
                label: "claude-code".to_owned(),
                command: "claude".to_owned(),
                icon: Some("claude"),
            },
            DockKey {
                label: "codex".to_owned(),
                command: "codex".to_owned(),
                icon: Some("codex"),
            },
        ];
    }
    let commands = app.available_agent_commands();
    if !commands.is_empty() {
        return commands
            .into_iter()
            .take(MAX_KEYS)
            .map(|item| DockKey {
                label: item.label,
                command: item.command,
                icon: item.icon,
            })
            .collect();
    }
    // 尚未探测完或环境中暂无匹配命令时仍展示品牌键位，点击打开启动菜单。
    [
        ("claude-code", "claude"),
        ("codex", "codex"),
        ("antigravity", "antigravity"),
    ]
    .into_iter()
    .map(|(label, icon)| DockKey {
        label: label.to_owned(),
        command: String::new(),
        icon: Some(icon),
    })
    .collect()
}

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn smooth(t: f32) -> f32 {
    let t = clamp01(t);
    t * t * (3.0 - 2.0 * t)
}

fn bump(t: f32, start: f32, end: f32, fade: f32) -> f32 {
    if t <= start || t >= end {
        return 0.0;
    }
    let u = (t - start) / (end - start);
    smooth((u / fade).min(1.0).min((1.0 - u) / fade))
}

fn icon_edge(kind: Option<&'static str>, base: f32, codex_edge: f32) -> f32 {
    match kind {
        Some("codex") => codex_edge,
        Some(_) => base,
        None => base - 2.0,
    }
}

fn key_rect(dock: Rect, index: usize) -> Rect {
    Rect::new(
        dock.x + DOCK_PAD + index as f32 * (KEY_SIZE + KEY_GAP),
        dock.y + DOCK_PAD,
        KEY_SIZE,
        KEY_SIZE,
    )
}

/// 推进空态动画状态；暂停时仅返回视觉快照而不改写持久相位。
fn advance_art(
    saved: &mut EmptyArt,
    now: Option<Instant>,
    art: Rect,
    dock: Rect,
    count: usize,
    hovered_key: Option<usize>,
) -> (EmptyArt, usize, f32) {
    let count = count.clamp(1, MAX_KEYS);
    let key_center_rel =
        |i: usize| (dock.x - art.x) + DOCK_PAD + i as f32 * (KEY_SIZE + KEY_GAP) + KEY_SIZE / 2.0;
    if let Some(now) = now {
        saved.cycle %= count;
        if let Some(prev) = saved.previous {
            // 切回视图时不补跑隐藏期间的动画。
            let dt = now.duration_since(prev).as_secs_f32().min(0.2);
            let next_phase = saved.phase + dt / CYCLE_PERIOD;
            if next_phase >= 1.0 {
                saved.phase = next_phase.fract();
                if hovered_key.is_none() {
                    saved.cycle = (saved.cycle + 1) % count;
                }
            } else {
                saved.phase = next_phase;
            }
            saved.spin = (saved.spin + dt / SPIN_PERIOD).fract();
            let active = hovered_key.unwrap_or(saved.cycle);
            let target_x = key_center_rel(active);
            let cur_x = saved.stem_x.unwrap_or(target_x);
            let k_stem = 1.0 - (-dt * 12.0).exp();
            saved.stem_x = Some(cur_x + (target_x - cur_x) * k_stem);
            let k_icon = 1.0 - (-dt * 14.0).exp();
            for (i, alpha) in saved.icon_alpha.iter_mut().enumerate() {
                let target_a = if i == active {
                    if hovered_key.is_some() { 0.94 } else { 0.76 }
                } else {
                    0.0
                };
                *alpha += (target_a - *alpha) * k_icon;
            }
        } else {
            let active = hovered_key.unwrap_or(saved.cycle);
            saved.stem_x.get_or_insert_with(|| key_center_rel(active));
        }
        saved.previous = Some(now);
        let active = hovered_key.unwrap_or(saved.cycle);
        let stem_x = saved.stem_x.unwrap_or_else(|| key_center_rel(active));
        (*saved, active, stem_x)
    } else {
        saved.previous = None;
        let snapshot = *saved;
        let active = hovered_key.unwrap_or(snapshot.cycle % count);
        let target_x = key_center_rel(active);
        let (stem_x, icon_alpha) = if hovered_key.is_some() {
            let mut alphas = [0.0; MAX_KEYS];
            alphas[active] = 0.94;
            (target_x, alphas)
        } else {
            (snapshot.stem_x.unwrap_or(target_x), snapshot.icon_alpha)
        };
        let view = EmptyArt {
            icon_alpha,
            ..snapshot
        };
        (view, active, stem_x)
    }
}

/// 绘制顶部凹槽键帽托盘与 1 到 3 个启动键。
#[allow(clippy::too_many_arguments)]
fn draw_dock(
    frame: &mut Frame<'_>,
    chrome: WorkbenchChrome,
    dark: bool,
    scale: f32,
    dock: Rect,
    icons: impl Iterator<Item = Option<&'static str>>,
    hovered_key: Option<usize>,
    active_idx: usize,
    clip: Rect,
) {
    frame.rect_clipped(dock, DOCK_RADIUS, chrome.field, clip);
    frame.stroke_rounded(
        dock.inset(0.25, 0.25),
        DOCK_RADIUS - 0.25,
        StrokeStyle::new(0.5),
        chrome.line,
        clip,
    );
    let white = Color::hex(0xFF_FFFF);
    let black = Color::hex(0x00_0000);
    for (i, kind) in icons.enumerate() {
        let base = key_rect(dock, i);
        let hot = hovered_key == Some(i);
        let ambient = hovered_key.is_none() && active_idx == i;
        let rect = if hot {
            Rect::new(base.x, base.y - 1.0, base.w, base.h)
        } else {
            base
        };
        let (fill, border) = if hot {
            (chrome.sel, chrome.sel_border)
        } else if ambient {
            if dark {
                (white.alpha(0.055), white.alpha(0.09))
            } else {
                (white.alpha(0.72), black.alpha(0.065))
            }
        } else if dark {
            (chrome.group, white.alpha(0.05))
        } else {
            (white.alpha(0.55), black.alpha(0.05))
        };
        if hot && let Some(shadow) = chrome.sel_shadow {
            let covered = frame.covered(rect, KEY_RADIUS);
            frame.shadow(rect, KEY_RADIUS, 4.0, 1.0, shadow, Some(covered));
        }
        frame.rect_clipped(rect, KEY_RADIUS, fill, clip);
        frame.stroke_rounded(
            rect.inset(0.25, 0.25),
            KEY_RADIUS - 0.25,
            StrokeStyle::new(0.5),
            border,
            clip,
        );
        let edge = icon_edge(kind, 18.0, 22.0);
        let icon = Rect::new(
            rect.x + (rect.w - edge) / 2.0,
            rect.y + (rect.h - edge) / 2.0,
            edge,
            edge,
        );
        draw_icon(frame, kind, icon, scale, chrome.mute, clip);
    }
}

/// 在正交折线上按弧长插值光点坐标。
fn point_on_bridge(ax: f32, bx: f32, y0: f32, y1: f32, u: f32) -> (f32, f32) {
    let mid_y = (y0 + y1) / 2.0;
    let len1 = mid_y - y0;
    let len2 = (bx - ax).abs();
    let len3 = y1 - mid_y;
    let total = (len1 + len2 + len3).max(1.0);
    let d = clamp01(u) * total;
    if d <= len1 {
        (ax, y0 + d)
    } else if d <= len1 + len2 {
        let f = if len2 > 0.0 { (d - len1) / len2 } else { 0.0 };
        (ax + (bx - ax) * f, mid_y)
    } else {
        (bx, mid_y + (d - len1 - len2))
    }
}

/// 绘制连接键帽与幽灵树的动态折线桥及下滑光点。
#[allow(clippy::too_many_arguments)]
fn draw_bridge(
    frame: &mut Frame<'_>,
    chrome: WorkbenchChrome,
    dark: bool,
    ax: f32,
    bx: f32,
    y0: f32,
    y1: f32,
    phase: f32,
    hovered: bool,
    clip: Rect,
) {
    let mid_y = (y0 + y1) / 2.0;
    let dx = bx - ax;
    let color = chrome.dot.alpha(if hovered { 0.34 } else { 0.20 });
    if dx.abs() < 0.8 {
        frame.stroke(&[Stroke::Line(bx, y0, bx, y1)], 1.0, color, clip);
    } else {
        let r = 5.0_f32.min(dx.abs() / 2.0);
        let path = if dx > 0.0 {
            [
                Stroke::Line(ax, y0, ax, mid_y - r),
                Stroke::Arc(ax + r, mid_y - r, r, FRAC_PI_2, PI),
                Stroke::Line(ax + r, mid_y, bx - r, mid_y),
                Stroke::Arc(bx - r, mid_y + r, r, -FRAC_PI_2, 0.0),
                Stroke::Line(bx, mid_y + r, bx, y1),
            ]
        } else {
            [
                Stroke::Line(ax, y0, ax, mid_y - r),
                Stroke::Arc(ax - r, mid_y - r, r, 0.0, FRAC_PI_2),
                Stroke::Line(ax - r, mid_y, bx + r, mid_y),
                Stroke::Arc(bx + r, mid_y + r, r, -PI, -FRAC_PI_2),
                Stroke::Line(bx, mid_y + r, bx, y1),
            ]
        };
        frame.stroke(&path, 1.0, color, clip);
    }
    let op = bump(phase, 0.04, 0.34, 0.24);
    if op > 0.01 {
        let (px, py) = point_on_bridge(ax, bx, y0, y1, (phase - 0.04) / 0.30);
        let halo_r = 4.6;
        let halo_alpha = if dark { 0.20 } else { 0.12 };
        frame.rect_clipped(
            Rect::new(px - halo_r, py - halo_r, halo_r * 2.0, halo_r * 2.0),
            halo_r,
            chrome.dot.alpha(op * halo_alpha),
            clip,
        );
        let dot_r = 2.0;
        frame.rect_clipped(
            Rect::new(px - dot_r, py - dot_r, dot_r * 2.0, dot_r * 2.0),
            dot_r,
            chrome.dot.alpha(op * 0.90),
            clip,
        );
    }
}

/// 在直线段上按周期切成短虚线并写入 `out`。
fn push_dashed_line(out: &mut Vec<Stroke>, (x0, y0): (f32, f32), (x1, y1): (f32, f32)) {
    const PERIOD: f32 = 5.5;
    const INK: f32 = 0.52;
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len = dx.hypot(dy);
    if len < PERIOD {
        out.push(Stroke::Line(x0, y0, x1, y1));
        return;
    }
    let count = (len / PERIOD).round().max(1.0) as usize;
    for i in 0..count {
        let from = (i as f32 + (1.0 - INK) / 2.0) / count as f32;
        let to = from + INK / count as f32;
        out.push(Stroke::Line(
            x0 + dx * from,
            y0 + dy * from,
            x0 + dx * to,
            y0 + dy * to,
        ));
    }
}

/// 绘制轻盈的虚线圆角矩形描边。
fn draw_dashed_rounded_rect(
    frame: &mut Frame<'_>,
    rect: Rect,
    radius: f32,
    width: f32,
    color: Color,
    clip: Rect,
) {
    let r = radius.min(rect.w / 2.0).min(rect.h / 2.0);
    let (l, t, ri, b) = (rect.x, rect.y, rect.right(), rect.bottom());
    let mut strokes = Vec::with_capacity(48);
    push_dashed_line(&mut strokes, (l + r, t), (ri - r, t));
    push_dashed_line(&mut strokes, (ri, t + r), (ri, b - r));
    push_dashed_line(&mut strokes, (ri - r, b), (l + r, b));
    push_dashed_line(&mut strokes, (l, b - r), (l, t + r));
    strokes.push(Stroke::Arc(l + r, t + r, r, -PI, -FRAC_PI_2));
    strokes.push(Stroke::Arc(ri - r, t + r, r, -FRAC_PI_2, 0.0));
    strokes.push(Stroke::Arc(ri - r, b - r, r, 0.0, FRAC_PI_2));
    strokes.push(Stroke::Arc(l + r, b - r, r, FRAC_PI_2, PI));
    frame.stroke(&strokes, width, color, clip);
}

/// 绘制小型中性四分之一圆弧旋转指示器，与侧栏行内转圈风格一致。
fn draw_mini_spinner(
    frame: &mut Frame<'_>,
    dot: Color,
    (cx, cy): (f32, f32),
    (radius, width): (f32, f32),
    turn: f32,
    opacity: f32,
    clip: Rect,
) {
    if opacity <= 0.01 {
        return;
    }
    frame.stroke_rounded(
        Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0),
        radius,
        StrokeStyle::new(width),
        dot.alpha(0.16 * opacity),
        clip,
    );
    let start = -FRAC_PI_2 + turn * TAU;
    frame.stroke(
        &[Stroke::Arc(cx, cy, radius, start, start + FRAC_PI_2)],
        width,
        dot.alpha(0.68 * opacity),
        clip,
    );
}

/// 绘制下方幽灵派发树（主行图标预览 + 2 行跟随脉冲唤醒的子任务）。
#[allow(clippy::too_many_arguments)]
fn draw_ghost_tree(
    frame: &mut Frame<'_>,
    chrome: WorkbenchChrome,
    scale: f32,
    tree: Rect,
    keys: &[DockKey],
    art_state: &EmptyArt,
    hovered: bool,
    clip: Rect,
) {
    frame.rect_clipped(tree, 11.0, chrome.group, clip);
    draw_dashed_rounded_rect(
        frame,
        tree.inset(0.25, 0.25),
        10.75,
        0.5,
        chrome.dot.alpha(if hovered { 0.24 } else { 0.14 }),
        clip,
    );

    let lead = Rect::new(tree.x + 7.0, tree.y + 6.0, (tree.w - 14.0).max(0.0), 28.0);
    frame.rect_clipped(lead, 7.0, chrome.dot.alpha(0.055), clip);

    // 主行左侧 16x16 图标槽位：按交叉淡入透明度预览当前或悬停键帽对应的 agent。
    let slot_cx = lead.x + 16.0;
    let slot_cy = lead.y + lead.h / 2.0;
    for (i, key) in keys.iter().enumerate() {
        let alpha = art_state.icon_alpha.get(i).copied().unwrap_or(0.0);
        if alpha > 0.02 {
            let edge = icon_edge(key.icon, 13.0, 16.0);
            let icon = Rect::new(slot_cx - edge / 2.0, slot_cy - edge / 2.0, edge, edge);
            frame.with_opacity(alpha, |frame| {
                draw_icon(frame, key.icon, icon, scale, chrome.mute, clip);
            });
        }
    }

    let phase = art_state.phase;
    let lead_pulse = bump(phase, 0.24, 0.62, 0.30);
    let c1 = bump(phase, 0.34, 0.78, 0.28);
    let c2 = bump(phase, 0.56, 0.96, 0.26);

    let lead_bar_w = ((lead.w - 60.0) * 0.62).max(20.0);
    frame.rect_clipped(
        Rect::new(lead.x + 32.0, slot_cy - 2.5, lead_bar_w, 5.0),
        2.5,
        chrome.dot.alpha(0.20 + lead_pulse * 0.14),
        clip,
    );
    draw_mini_spinner(
        frame,
        chrome.dot,
        (lead.right() - 13.5, slot_cy),
        (4.5, 1.35),
        (art_state.spin * 0.92).fract(),
        1.0,
        clip,
    );

    let row1_cy = lead.bottom() + 6.0 + 9.0;
    let row2_cy = lead.bottom() + 30.0 + 9.0;
    let branch_x = slot_cx;
    let r = 4.0;
    let stem1_alpha = if hovered { 0.26 } else { 0.14 + c1 * 0.14 };
    let stem2_alpha = if hovered { 0.26 } else { 0.14 + c2 * 0.14 };
    frame.stroke(
        &[
            Stroke::Line(branch_x, lead.bottom(), branch_x, row1_cy - r),
            Stroke::Arc(branch_x + r, row1_cy - r, r, FRAC_PI_2, PI),
            Stroke::Line(branch_x + r, row1_cy, branch_x + 8.0, row1_cy),
        ],
        1.0,
        chrome.dot.alpha(stem1_alpha),
        clip,
    );
    frame.stroke(
        &[
            Stroke::Line(branch_x, row1_cy - r, branch_x, row2_cy - r),
            Stroke::Arc(branch_x + r, row2_cy - r, r, FRAC_PI_2, PI),
            Stroke::Line(branch_x + r, row2_cy, branch_x + 8.0, row2_cy),
        ],
        1.0,
        chrome.dot.alpha(stem2_alpha),
        clip,
    );

    let child_left = branch_x + 11.0;
    let child_right = tree.right() - 14.0;
    let bar_span = (child_right - (child_left + 15.0) - 18.0).max(16.0);

    // 子任务 1：旋转弧随光点柔和唤醒。
    frame.rect_clipped(
        Rect::new(child_left, row1_cy - 4.0, 8.0, 8.0),
        4.0,
        chrome.dot.alpha(0.11 + c1 * 0.17),
        clip,
    );
    frame.rect_clipped(
        Rect::new(child_left + 15.0, row1_cy - 2.25, bar_span * 0.72, 4.5),
        2.25,
        chrome.dot.alpha(0.13 + c1 * 0.15),
        clip,
    );
    draw_mini_spinner(
        frame,
        chrome.dot,
        (child_right, row1_cy),
        (4.0, 1.3),
        (art_state.spin * 1.1).fract(),
        0.16 + c1 * 0.70,
        clip,
    );

    // 子任务 2：完成勾随后亮起。
    frame.rect_clipped(
        Rect::new(child_left, row2_cy - 4.0, 8.0, 8.0),
        4.0,
        chrome.dot.alpha(0.085 + c2 * 0.15),
        clip,
    );
    frame.rect_clipped(
        Rect::new(child_left + 15.0, row2_cy - 2.25, bar_span * 0.50, 4.5),
        2.25,
        chrome.dot.alpha(0.10 + c2 * 0.14),
        clip,
    );
    let check_alpha = (0.14 + c2 * 0.66) * 0.78;
    let check = [
        Stroke::Line(
            child_right - 3.3,
            row2_cy + 0.2,
            child_right - 1.1,
            row2_cy + 2.4,
        ),
        Stroke::Line(
            child_right - 1.1,
            row2_cy + 2.4,
            child_right + 3.4,
            row2_cy - 2.2,
        ),
    ];
    frame.stroke(&check, 1.3, chrome.dot.alpha(check_alpha), clip);
}

pub(super) fn draw(app: &mut App, frame: &mut Frame<'_>, area: Rect, clip: Rect) {
    if app.agents.active_remote.is_none() && !matches!(app.agents.scope, AgentScope::Machine(_)) {
        app.ensure_agent_commands_probed();
    }
    let chrome = WorkbenchChrome::of(&app.palette);
    let dark = app.palette.dark;
    let scale = app.metrics.scale;
    let keys = dock_keys(app);
    let n = keys.len().clamp(1, MAX_KEYS);
    let available = (area.w - 20.0).max(0.0);

    let dock_w = n as f32 * KEY_SIZE + (n.saturating_sub(1)) as f32 * KEY_GAP + DOCK_PAD * 2.0;
    let tree_w = (available - 12.0).clamp(156.0, 188.0).min(available);
    let stage_w = tree_w.max(dock_w);

    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let title_h = (app.fonts.ui + 6.0).max(20.0);
    let hint_h = 18.0;
    let button_h = 30.0;
    let copy_h = title_h + 3.0 + hint_h + 12.0 + button_h;
    let show_art = available >= dock_w && area.h >= STAGE_H + 16.0 + copy_h + 24.0;
    let cx = area.x + area.w / 2.0;
    let total_h = if show_art {
        STAGE_H + 16.0 + copy_h
    } else {
        copy_h
    };
    let top = area.y + ((area.h - total_h) * 0.42).max(12.0);
    let art_inner = Rect::new(
        (cx - stage_w / 2.0).round(),
        top.round(),
        stage_w.round(),
        STAGE_H,
    );
    let art = art_inner.inset(-ART_PAD, -ART_PAD);
    let dock = Rect::new((cx - dock_w / 2.0).round(), art_inner.y, dock_w, DOCK_H);
    let tree = Rect::new(
        (cx - tree_w / 2.0).round(),
        (dock.bottom() + BRIDGE_H).round(),
        tree_w.round(),
        TREE_H,
    );

    let mut hovered_key = None;
    if show_art {
        for (i, key) in keys.iter().enumerate() {
            let target = AgentTarget::LaunchCommand {
                label: key.label.clone(),
                command: key.command.clone(),
            };
            if app.pointer.hover == Hover::Agent(target.key()) {
                hovered_key = Some(i);
            }
            app.hits
                .agents
                .push((key_rect(dock, i).intersect(clip), target));
        }
        if frame.damaged(art) {
            let art_clip = clip.intersect(art);
            let now = app.can_animate_agent_art().then(Instant::now);
            if now.is_some() {
                app.note_agent_spinner(art, clip);
            }
            let (art_state, active_idx, stem_x_rel) =
                advance_art(&mut app.agents.empty_art, now, art, dock, n, hovered_key);
            draw_dock(
                frame,
                chrome,
                dark,
                scale,
                dock,
                keys.iter().map(|key| key.icon),
                hovered_key,
                active_idx,
                art_clip,
            );
            draw_bridge(
                frame,
                chrome,
                dark,
                art.x + stem_x_rel,
                cx,
                dock.bottom(),
                tree.y,
                art_state.phase,
                hovered_key.is_some(),
                art_clip,
            );
            draw_ghost_tree(
                frame,
                chrome,
                scale,
                tree,
                &keys,
                &art_state,
                hovered_key.is_some(),
                art_clip,
            );
        }
    }

    let title_y = if show_art {
        art_inner.bottom() + 16.0
    } else {
        top
    };
    let title_rect = Rect::new(area.x, title_y, area.w, title_h);
    let title = truncate_text(frame, ui_font, t!("agents-lane-empty"), available);
    let title_x = cx - frame.measure(ui_font, &title) / 2.0;
    crate::view::ui_text(frame, app, title_x, title_rect, &title, chrome.ink, clip);

    let shortcut = winc_keymap::shortcut(winc_keymap::Action::QuickOpen).unwrap_or_default();
    let (hint_raw, hint_color) = if let Some(i) = hovered_key {
        (
            t!("agents-launch-kind", name = keys[i].label.as_str()),
            chrome.mute,
        )
    } else if shortcut.is_empty() {
        (t!("agents-empty-dock-hint-nokey").to_owned(), chrome.dim)
    } else {
        (
            t!("agents-empty-dock-hint", key = shortcut.as_str()),
            chrome.dim,
        )
    };
    let hint = truncate_text(frame, small_font, &hint_raw, available);
    let hint_w = frame.measure(small_font, &hint);
    let hint_rect = Rect::new(area.x, title_rect.bottom() + 3.0, area.w, hint_h);
    let hint_x = cx - hint_w / 2.0;
    crate::view::ui_text_small(frame, app, hint_x, hint_rect, &hint, hint_color, clip);
    if hovered_key.is_none() && !shortcut.is_empty() {
        let hit = Rect::new(hint_x - 4.0, hint_rect.y, hint_w + 8.0, hint_rect.h).intersect(clip);
        app.hits.agents.push((hit, AgentTarget::Command));
    }

    let label = truncate_text(
        frame,
        ui_font,
        t!("agents-launch"),
        (available - 42.0).max(0.0),
    );
    let btn_w = (frame.measure(ui_font, &label) + 42.0).min(available);
    let btn_y = (hint_rect.bottom() + 12.0)
        .min(area.bottom() - button_h)
        .max(area.y);
    let btn = Rect::new((cx - btn_w / 2.0).round(), btn_y.round(), btn_w, button_h);
    let target = AgentTarget::LaunchMenu;
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    let fill = if hovered { chrome.sel } else { chrome.hover };
    let text_color = if hovered { chrome.ink } else { chrome.mute };
    frame.rect_clipped(btn, KEY_RADIUS, fill, clip);
    frame.stroke_rounded(
        btn.inset(0.25, 0.25),
        KEY_RADIUS - 0.25,
        StrokeStyle::new(0.5),
        chrome.sel_border,
        clip,
    );
    crate::icons::plus(
        frame,
        (btn.x + 17.0, btn.y + btn.h / 2.0),
        10.5,
        text_color,
        clip,
    );
    crate::view::ui_text(frame, app, btn.x + 29.0, btn, &label, text_color, clip);
    app.hits.agents.push((btn.intersect(clip), target));
}
