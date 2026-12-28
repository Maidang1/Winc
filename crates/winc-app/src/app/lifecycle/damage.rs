//! 增量重绘：光标闪烁、agent 转圈图标和终端输出的局部脏区（`damage_next_frame`）。
//!
//! 所有常规 [`App::request_redraw`] 均默认触发整帧重绘（[`FrameDamage::Full`]）；只有明确仅改变
//! 光标闪烁可见性、转圈角度或终端某几行的路径才会标记局部脏区，且同帧内任何额外重绘请求都会自动升级为
//! 整帧重绘，避免遗漏侧栏、顶栏、状态栏或浮层更新。
//!
//! 渲染器对每块脏区各调用一次 `view::draw`；它的缓冲太旧时仍会整窗绘制一次，见
//! [`App::enter_draw_pass`]。

use std::cell::RefCell;

use cpui_render::Rect;
use winc_pty::protocol::Modes;

use super::*;
use crate::app::Focus;

/// agent 转圈图标两次转动的间隔（每秒 12 次）：agent 一跑几十分钟，不按屏幕刷新率重画。
const SPIN_STEP: Duration = Duration::from_millis(83);
/// 最多分几块重画，与渲染器记录的块数相同；更多时渲染器会合并出很大的一块。
const MAX_PARTS: usize = 3;

/// 下一帧所需的重绘范围。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(in crate::app) enum FrameDamage {
    /// 整窗重绘（所有普通 `request_redraw` 的默认行为）。
    #[default]
    Full,
    /// 自上一帧绘制以来仅光标闪烁可见性翻转。
    Blink,
    /// 自上一帧绘制以来仅 agent 的转圈图标转动、终端的一部分变化（见 [`Parts`]）。
    Parts,
}

/// [`FrameDamage::Parts`] 要重画的部分。
#[derive(Debug, Default)]
struct Parts {
    /// 转圈图标。
    spin: bool,
    /// 各个终端（编号）变化的范围。
    terminals: Vec<(u16, Rect)>,
}

impl Parts {
    /// 加上终端 `areas` 变化的范围，同一个终端的合成一块。
    fn add(&mut self, areas: Vec<(u16, Rect)>) {
        for (id, rect) in areas {
            if let Some((_, old)) = self.terminals.iter_mut().find(|(at, _)| *at == id) {
                *old = union(*old, rect);
            } else {
                self.terminals.push((id, rect));
            }
        }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(
        x,
        y,
        a.right().max(b.right()) - x,
        a.bottom().max(b.bottom()) - y,
    )
}

/// 一个终端最近一次画在哪里，用于判断新的输出要重画哪些行。
pub(crate) struct DrawnTerminal {
    /// 终端的编号。
    pub(crate) id: u16,
    /// 内容的范围，含左边的色带和右边的滚动条。
    pub(crate) area: Rect,
    /// 屏幕上各行的（绝对行号，上沿）和行高。
    pub(crate) rows: Vec<(u64, f32)>,
    pub(crate) line_height: f32,
    /// 画的时候的回滚缓冲、视口、模式和光标所在行（隐藏时为 `None`）：前三项变了，各行的位置可能
    /// 都变了。
    pub(crate) history: (u64, u64),
    pub(crate) viewport: (u64, f32),
    pub(crate) modes: Modes,
    pub(crate) cursor_row: Option<u16>,
}

/// 增量重绘的帧间状态，保存在 [`FrameState`] 中。
#[derive(Default)]
pub(crate) struct IncrementalRedraw {
    /// 下一帧待应用的重绘范围。
    pub(in crate::app) damage: FrameDamage,
    /// 当前帧是否正在执行局部重绘（`view::draw` 据此保留既有命中表并跳过未受损区域）。
    pub(crate) partial: bool,
    /// 上一次完整帧记录的所有闪烁光标逻辑矩形（含 1px 抗锯齿外扩）。
    blink_rects: RefCell<Vec<Rect>>,
    /// 上一次完整帧画的 agent 转圈图标，同一列的合成一块。
    spin_rects: RefCell<Vec<Rect>>,
    /// 下一帧局部重画的部分，只在 `damage` 为 [`FrameDamage::Parts`] 时有意义。
    parts: Parts,
    /// 各个终端最近一次画在哪里。
    drawn_terminals: RefCell<Vec<DrawnTerminal>>,
    /// 有一帧请求过却没有画（见 [`App::skip_frame`]）：下一帧必须画整窗。
    skipped: bool,
    /// 上一帧是否画了转圈图标。
    spun: bool,
    /// 上一帧开始绘制的时刻。
    last_draw: Option<Instant>,
    /// 按刷新率推迟的终端输出：（到时间后请求重画的时刻，各终端变化的范围）。
    paced: Option<(Instant, Parts)>,
    /// 转圈图标下一次转动的时刻。
    pub(in crate::app) spin_due: Option<Instant>,
    /// 上一帧是否实际命中了局部重绘路径（供回归测试断言）。
    #[cfg(test)]
    last_partial: bool,
}

impl App {
    /// 仅因光标闪烁相位翻转请求重绘；若本帧已有其他重绘请求，保持整窗重绘。
    pub(in crate::app) fn request_blink_redraw(&mut self) {
        self.request_partial_redraw(FrameDamage::Blink);
    }

    /// 请求范围为 `damage` 的局部重绘；已有其他范围的请求时改为整窗重绘。
    fn request_partial_redraw(&mut self, damage: FrameDamage) {
        let skipped = self.frame.incremental.skipped;
        let pending = &mut self.frame.incremental.damage;
        *pending = if !skipped && (!self.frame.dirty || *pending == damage) {
            damage
        } else {
            FrameDamage::Full
        };
        self.frame.dirty = true;
    }

    /// 请求只重画转圈图标（`spin`）和各终端变化的范围；与已经请求的局部重绘合在一起。
    fn request_parts(&mut self, spin: bool, terminals: Vec<(u16, Rect)>) {
        // 动画的最后一帧可能正好落在这里，只画一部分会漏掉它。
        if self.animating() {
            self.request_redraw();
            return;
        }
        if !self.frame.dirty {
            self.frame.incremental.parts = Parts::default();
        }
        self.request_partial_redraw(FrameDamage::Parts);
        let parts = &mut self.frame.incremental.parts;
        parts.spin |= spin;
        parts.add(terminals);
    }

    /// 放弃这次请求的一帧，屏幕上留着上一帧。
    pub(in crate::app) fn skip_frame(&mut self) {
        self.frame.dirty = false;
        self.frame.incremental.skipped = true;
    }

    /// 终端的输出改变了 `areas`：重画这些范围。
    ///
    /// 面板收到输出就请求重画。只有编辑区终端更新时，距上一帧不足一个刷新间隔就等到那时再画。
    pub(in crate::app) fn request_terminal_redraw(&mut self, areas: Vec<(u16, Rect)>) {
        if areas.iter().any(|&(id, _)| self.terminal.in_panel(id)) {
            self.request_parts(false, areas);
            return;
        }
        let now = Instant::now();
        let due = (self.frame.incremental.last_draw).map(|at| at + self.frame.frame_interval);
        match due {
            Some(due) if now < due => {
                let paced = &mut self.frame.incremental.paced;
                (paced.get_or_insert_with(|| (due, Parts::default())).1).add(areas);
            }
            _ => self.request_parts(false, areas),
        }
    }

    /// 推迟的终端输出到时间时请求重画；返回下一次要醒来的时刻。
    pub(in crate::app) fn terminal_pace_tick(&mut self, now: Instant) -> Option<Instant> {
        let due = self.frame.incremental.paced.as_ref()?.0;
        if now < due {
            return Some(due);
        }
        if let Some((_, parts)) = self.frame.incremental.paced.take() {
            self.request_parts(false, parts.terminals);
        }
        None
    }

    /// 记下终端这次画在哪里；同一 PTY 在多个窗格并排显示时保留各自区域。
    pub(crate) fn note_terminal(&self, drawn: DrawnTerminal) {
        let mut all = self.frame.incremental.drawn_terminals.borrow_mut();
        all.retain(|old| old.id != drawn.id || old.area != drawn.area);
        all.push(drawn);
    }

    /// 终端 `id` 收到输出之后要重画的范围；不能只重画一部分时返回 `None`。
    ///
    /// `rows` 是变化的行（屏幕上的行号）；`in_place` 表示其余的行没有移动，此时只重画这些行和光标
    /// 原来、现在所在的行，否则重画整个终端。
    pub(in crate::app) fn terminal_change(
        &self,
        id: u16,
        rows: &[u16],
        in_place: bool,
    ) -> Option<(u16, Rect)> {
        let t = &self.terminal;
        let editor = t.editor_at(t.group_of(id)?);
        // 查找的匹配、组字和结束说明不只在变化的行里。
        if t.find.is_some() || t.crashed || t.error.is_some() || !self.ime.preedit.is_empty() {
            return None;
        }
        let tab = t
            .shown_tabs()
            .flat_map(|tab| tab.panes())
            .find(|tab| tab.id == id)?;
        if tab.ended.is_some() {
            return None;
        }
        // 显示成对话时终端不在画面上，只画一个点：画完才给辅助进程额度。
        if editor.is_some_and(|doc| {
            self.editor_terminal_pane(doc)
                .map_or_else(|| self.chat_address(doc).is_some(), |pane| {
                    self.chat_address_in(doc, pane.id).is_some()
                })
        }) {
            let at = self.layout.editor;
            return Some((id, Rect::new(at.x, at.y, 1.0, 1.0)));
        }
        // 同一终端只保留当前仍可见的窗格区域，避免切回对话或关闭分屏后残留旧区域。
        let visible_areas: Option<Vec<Rect>> = editor.map(|doc| {
            if self.panes.rects.is_empty() {
                if self.editor.active().is_some_and(|d| d.id == doc)
                    && self.chat_address_in(doc, self.editor.panes.focused).is_none()
                {
                    vec![self.layout.editor]
                } else {
                    Vec::new()
                }
            } else {
                let focused_doc = self.editor.active().map(|d| d.id);
                self.panes
                    .rects
                    .iter()
                    .filter_map(|pane| {
                        let active = if pane.id == self.editor.panes.focused {
                            focused_doc
                        } else {
                            self.editor
                                .panes
                                .other(pane.id)
                                .and_then(|other| other.active)
                        };
                        (active == Some(doc) && self.chat_address_in(doc, pane.id).is_none())
                            .then_some(pane.editor)
                    })
                    .collect()
            }
        });
        let all = self.frame.incremental.drawn_terminals.borrow();
        let mut combined: Option<Rect> = None;
        for drawn in all.iter().filter(|drawn| {
            drawn.id == id
                && visible_areas.as_ref().is_none_or(|areas| {
                    areas.iter().any(|area| {
                        let ix = area.intersect(drawn.area);
                        ix.w > 0.0 && ix.h > 0.0
                    })
                })
        }) {
            let rect = if !in_place
                || tab.history != drawn.history
                || tab.viewport() != drawn.viewport
                || tab.modes != drawn.modes
                || !tab.blocks.is_empty()
                || !tab.images.is_empty()
            {
                drawn.area
            } else {
                let cursor = tab.cursor.visible.then_some(tab.cursor.row);
                let mut area: Option<Rect> = None;
                let mut missing = false;
                for &row in rows.iter().chain(&drawn.cursor_row).chain(&cursor) {
                    let number = tab.history.1 + u64::from(row);
                    let Some(&(_, y)) = drawn.rows.iter().find(|(at, _)| *at == number) else {
                        missing = true;
                        break;
                    };
                    // 字形可能略微超出行高。
                    let (lh, spill) = (drawn.line_height, drawn.line_height / 4.0);
                    let row = Rect::new(drawn.area.x, y - spill, drawn.area.w, lh + spill * 2.0);
                    area = Some(area.map_or(row, |area| union(area, row)));
                }
                if missing {
                    drawn.area
                } else {
                    // 没有要画的行时也要画一次：画完才给辅助进程额度，让它发下一帧。
                    area.map_or(drawn.area, |area| area.intersect(drawn.area))
                }
            };
            combined = Some(combined.map_or(rect, |old| union(old, rect)));
        }
        combined.map(|rect| (id, rect))
    }

    /// 记录一处参与闪烁的光标矩形（完整帧期间调用，不论当前 `blink.visible` 为真或假）。
    pub(crate) fn note_blink_rect(&self, rect: Rect) {
        if !self.frame.incremental.partial && rect.w > 0.0 && rect.h > 0.0 {
            self.frame
                .incremental
                .blink_rects
                .borrow_mut()
                .push(rect.inset(-1.0, -1.0));
        }
    }

    /// 记录完整帧里画在 `rect` 的 agent 转圈图标：之后按 [`SPIN_STEP`] 只重画这一小块；在 `clip`
    /// 里看不见的不重画。同一列的图标合成一块，渲染器对每块都要重新走一遍绘制。
    pub(crate) fn note_agent_spinner(&self, rect: Rect, clip: Rect) {
        // 外扩 1px，包含抗锯齿的边缘。
        let rect = rect.inset(-1.0, -1.0).intersect(clip);
        if self.frame.incremental.partial || rect.w <= 0.0 || rect.h <= 0.0 {
            return;
        }
        let mut rects = self.frame.incremental.spin_rects.borrow_mut();
        let column =
            (rects.iter_mut()).find(|r| (r.x - rect.x).abs() < 0.5 && (r.w - rect.w).abs() < 0.5);
        if let Some(column) = column {
            let (top, bottom) = (column.y.min(rect.y), column.bottom().max(rect.bottom()));
            *column = Rect::new(column.x, top, column.w, bottom - top);
        } else {
            rects.push(rect);
        }
    }

    /// 画完一帧后安排转圈图标的下一次转动。
    pub(in crate::app) fn schedule_agent_spin(&mut self, started: Instant) {
        let spins = !self.frame.incremental.spin_rects.borrow().is_empty() && self.animations_on();
        let redraw = &mut self.frame.incremental;
        redraw.last_draw = Some(started);
        // 这一帧没有画图标（例如只画了终端的输出）时不重新计时，否则输出不停时图标一直不转。
        let due = redraw.spin_due.filter(|_| !redraw.spun);
        redraw.spin_due = spins.then(|| due.unwrap_or(started + SPIN_STEP));
    }

    /// 到了转动的时刻时请求重画；返回下一次要醒来的时刻。
    pub(in crate::app) fn agent_spin_tick(&mut self, now: Instant) -> Option<Instant> {
        let due = self.frame.incremental.spin_due?;
        if now < due {
            return Some(due);
        }
        self.frame.incremental.spin_due = None;
        self.request_parts(true, Vec::new());
        None
    }

    /// 装饰动画只在前台且可以局部重绘时运行，避免弹窗打开后持续重画整窗。
    pub(crate) fn can_animate_agent_art(&self) -> bool {
        self.window.focused && !self.unseen() && self.animations_on() && self.can_partial_parts()
    }

    /// 当前能否只重画图标和终端的一部分：没有动画，也没有可能盖住它们的浮层。
    fn can_partial_parts(&self) -> bool {
        !self.animating()
            && !self.settings.open
            && self.settings.motion.is_none()
            && !self.overlays.has_dialog()
            && self.overlays.alert.is_none()
            && !self.overlays.picker.open
            && self.popup().is_none()
            && !self.caches.highlight_pending
            // 这两类点击范围每次绘制都会追加，局部绘制时会重复。
            && self.hits.lsp_tips.is_empty()
            && self.hits.merge.is_empty()
    }

    /// 进入一次 `view::draw`，返回这次是否从局部绘制改成了完整绘制（画完后交给
    /// [`Self::leave_draw_pass`]）。
    ///
    /// 声明了脏区，渲染器也可能要整窗重画：刚画过整帧，另一个缓冲还是更早的画面。这时照完整帧
    /// 画，点击范围和图标的位置都重新记录。
    pub(crate) fn enter_draw_pass(&mut self, frame: &cpui_render::Frame<'_>) -> bool {
        if !self.frame.incremental.partial {
            return false;
        }
        // 每次绘制的范围是一个矩形：包含窗口四角的就是整个窗口。
        let w = self.layout.window;
        let (right, bottom) = (w.right() - 2.0, w.bottom() - 2.0);
        let whole = [(w.x, w.y), (right, w.y), (w.x, bottom), (right, bottom)]
            .iter()
            .all(|&(x, y)| frame.damaged(Rect::new(x, y, 1.0, 1.0)));
        if whole {
            self.frame.incremental.partial = false;
            self.frame.incremental.spun = true;
            self.ime.cursor = None;
            self.clear_partial_rects();
        }
        whole
    }

    /// 结束一次 `view::draw`；`whole` 是 [`Self::enter_draw_pass`] 的返回值。
    pub(crate) fn leave_draw_pass(&mut self, whole: bool) {
        if whole {
            self.frame.incremental.partial = true;
        }
    }

    fn clear_partial_rects(&self) {
        self.frame.incremental.blink_rects.borrow_mut().clear();
        self.frame.incremental.spin_rects.borrow_mut().clear();
        self.frame.incremental.drawn_terminals.borrow_mut().clear();
    }

    /// 当前是否处于无浮层/动画干扰、可直接局部重绘闪烁光标的状态。
    fn can_partial_blink(&self) -> bool {
        if self.animating()
            || self.spinning()
            || self.settings.open
            || self.settings.motion.is_some()
            || self.overlays.has_dialog()
            || self.overlays.alert.is_some()
            || self.caches.highlight_pending
        {
            return false;
        }
        match self.focus {
            Focus::Editor => {
                self.panes.card.is_none()
                    && self.editor.active().is_some_and(|doc| {
                        !doc.is_surface()
                            && doc.diff.is_none()
                            && doc.log.is_none()
                            && doc.hex.is_none()
                            && doc.shows_text()
                            && doc.preview_mode() == winc_editor::PreviewMode::Source
                            && self.preview.markdown.area.h <= 0.0
                            && self.preview.pdf.area.h <= 0.0
                    })
            }
            Focus::Picker => self.overlays.picker.places().is_none(),
            Focus::Search
            | Focus::Replace
            | Focus::Prompt
            | Focus::GlobalQuery
            | Focus::GlobalReplace
            | Focus::GlobalInclude
            | Focus::GlobalExclude
            | Focus::CommitMessage
            | Focus::TabRename
            | Focus::TreeFilter
            | Focus::AgentQuery
            | Focus::AgentChat => true,
            Focus::AgentBoard => self.agents.board.has_active_field(),
            _ => false,
        }
    }

    /// 在 `renderer.draw` 前声明本帧的增量脏区；返回是否启用局部绘制路径。
    pub(in crate::app) fn begin_frame_damage(
        &mut self,
        renderer: &mut cpui_render::Renderer,
        damage: FrameDamage,
    ) -> bool {
        let parts = std::mem::take(&mut self.frame.incremental.parts);
        self.frame.incremental.skipped = false;
        self.frame.incremental.spun = false;
        if damage == FrameDamage::Blink && self.can_partial_blink() {
            let rects = self.frame.incremental.blink_rects.borrow();
            if rects.is_empty() {
                renderer.damage_next_frame(Rect::new(0.0, 0.0, 0.0, 0.0));
            } else {
                for &rect in rects.iter() {
                    renderer.damage_next_frame(rect);
                }
            }
            return true;
        }
        if damage == FrameDamage::Parts && self.can_partial_parts() {
            let mut rects: Vec<Rect> = parts.terminals.iter().map(|&(_, rect)| rect).collect();
            if parts.spin {
                rects.extend(self.frame.incremental.spin_rects.borrow().iter());
            }
            if (1..=MAX_PARTS).contains(&rects.len()) {
                for &rect in &rects {
                    renderer.damage_next_frame(rect);
                }
                self.frame.incremental.spun = parts.spin;
                return true;
            }
        }
        // 整帧包含推迟的终端输出。
        self.frame.incremental.paced = None;
        self.frame.incremental.spun = true;
        self.clear_partial_rects();
        false
    }

    /// `renderer.draw` 结束后清除局部绘制标记。
    pub(in crate::app) fn end_frame_damage(&mut self) {
        #[cfg(test)]
        {
            self.frame.incremental.last_partial = self.frame.incremental.partial;
        }
        self.frame.incremental.partial = false;
    }

    #[cfg(test)]
    pub(in crate::app) fn has_recorded_blink_rects(&self) -> bool {
        !self.frame.incremental.blink_rects.borrow().is_empty()
    }

    /// 转动一次图标，返回要重画的范围。
    #[cfg(test)]
    pub(in crate::app) fn spin_for_test(&mut self) -> Vec<Rect> {
        self.request_parts(true, Vec::new());
        self.frame.incremental.spin_rects.borrow().clone()
    }

    /// 立即请求重画终端变化的范围，不按刷新率推迟。
    #[cfg(test)]
    pub(in crate::app) fn redraw_terminal_for_test(&mut self, area: (u16, Rect)) {
        self.request_parts(false, vec![area]);
    }

    #[cfg(test)]
    pub(in crate::app) fn last_frame_was_partial(&self) -> bool {
        self.frame.incremental.last_partial
    }
}
