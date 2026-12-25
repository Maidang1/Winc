//! 在侧栏上左右横滑切换工作区。
//!
//! 每个工作区是独立的一份界面状态，滑动途中画不出另一个工作区的列表：现在的列表跟着手指移动
//! 并淡出，松手后换到相邻的工作区，它的列表从另一侧滑入，窗口底色同时过渡。

use std::time::{Duration, Instant};

use winc_theme::tint::Tint;

use super::spaces::SpaceKind;
use super::{AgentScope, AgentTarget, ownership};
use crate::app::App;
use crate::app::animation::{Clock, VIEW_SLIDE};

/// 松手时滑过多少（逻辑像素）才切换。
const COMMIT: f32 = 72.0;
/// 列表最多跟手移动多少（逻辑像素）。
const TRAVEL: f32 = 96.0;

/// 松手后多久之内的滚动仍算上一次手势：系统把惯性滚动报成一次新的手势，不能让它再切换一次。
const INERTIA_GAP: Duration = Duration::from_millis(200);

/// 正在进行的横滑。
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Swipe {
    /// 累计的横向位移（逻辑像素）；向左滑、去后一个工作区时为负。
    pub(crate) dx: f32,
    /// 手指离开的时间；之后的惯性滚动忽略。
    done: Option<Instant>,
}

/// 切换工作区后新列表滑入。
#[derive(Debug, Clone, Copy)]
pub(crate) struct Arrival {
    /// 新工作区在后面（从右边滑入）。
    pub(crate) forward: bool,
    /// 切换之前的窗口底色。
    pub(crate) from: Option<Tint>,
    /// 进度。
    pub(crate) clock: Clock,
}

impl App {
    /// 处理侧栏上的触控板手势：以横向为主时跟手移动，返回是否已处理。
    ///
    /// `fresh` 表示新的手势，`ended` 表示手指离开。
    pub(in crate::app) fn swipe_spaces(
        &mut self,
        (dx, dy): (f32, f32),
        fresh: bool,
        ended: bool,
    ) -> bool {
        let inertia = (self.agents.swipe.and_then(|s| s.done))
            .is_some_and(|at| at.elapsed() < INERTIA_GAP);
        if fresh && !inertia {
            self.agents.swipe = None;
        }
        if self.agents.swipe.is_none() {
            let (x, y) = self.pointer.mouse;
            let inside = self.workbench_shown()
                && self.panels.sidebar.visible
                && !self.sidebar_on_page()
                && (self.layout.sidebar.contains(x, y) || self.layout.shell.footer.contains(x, y));
            if !fresh || !inside || dx.abs() <= dy.abs() {
                return false;
            }
            self.agents.swipe = Some(Swipe::default());
        }
        let Some(swipe) = &mut self.agents.swipe else {
            return false;
        };
        if swipe.done.is_some() {
            return true;
        }
        swipe.dx += dx;
        if ended {
            let dx = swipe.dx;
            swipe.done = Some(Instant::now());
            swipe.dx = 0.0;
            if dx.abs() >= COMMIT {
                self.step_space(dx < 0.0);
            }
        }
        self.request_redraw();
        true
    }

    /// 切到相邻的工作区：`forward` 为真时是后一个；已经在两端时不动。
    pub(crate) fn step_space(&mut self, forward: bool) {
        let spaces = self.agent_spaces();
        let Some(at) = spaces.iter().position(|s| s.current) else {
            return;
        };
        let next = if forward {
            Some(at + 1)
        } else {
            at.checked_sub(1)
        };
        let Some(space) = next.and_then(|i| spaces.get(i)) else {
            return;
        };
        // 只是换显示范围、不换工作区时，新的列表就在这里滑入；换工作区时由窗口在切换后开始。
        let same_slot = match &space.kind {
            SpaceKind::All => true,
            SpaceKind::Local(root) => {
                self.agents.slot_scope.is_none()
                    && (self.editor.root())
                        .is_some_and(|cur| ownership::canonical(cur) == ownership::canonical(root))
            }
            _ => false,
        };
        if same_slot {
            let from = self.agents.tinted.as_ref().map(|t| t.tint);
            self.arrive(forward, from);
        }
        let target: AgentTarget = space.target();
        self.activate_agent_target(target);
        self.relayout();
    }

    /// 开始播放列表滑入；`from` 是切换之前的窗口底色。
    pub(crate) fn arrive(&mut self, forward: bool, from: Option<Tint>) {
        self.agents.arrival = self.clock(VIEW_SLIDE).map(|clock| Arrival {
            forward,
            from,
            clock,
        });
        self.request_redraw();
    }

    /// 从另一个工作区换过来之后开始滑入，并忽略那一次手势余下的惯性滚动。
    ///
    /// `from_index`、`from` 是上一个工作区在底栏中的序号和它的窗口底色。
    pub(crate) fn arrive_from(&mut self, from_index: usize, from: Option<Tint>) {
        if !self.workbench_shown() {
            return;
        }
        self.agents.swipe = Some(Swipe {
            dx: 0.0,
            done: Some(Instant::now()),
        });
        let forward = self.own_space_index() >= from_index;
        self.arrive(forward, from);
    }

    /// 这一份界面状态所属的工作区在底栏中的序号；找不到时为 0。
    pub(crate) fn own_space_index(&self) -> usize {
        let root = self.editor.root().map(ownership::canonical);
        let own = |kind: &SpaceKind| match (kind, &self.agents.slot_scope) {
            (SpaceKind::Remote(ws), Some(AgentScope::RemoteWorkspace(own))) => ws == own,
            (SpaceKind::Machine(name), Some(AgentScope::Machine(own))) => name == own,
            (SpaceKind::Local(path), None) => Some(ownership::canonical(path)) == root,
            _ => false,
        };
        (self.agent_spaces().iter())
            .position(|s| own(&s.kind))
            .unwrap_or(0)
    }

    /// 侧栏列表现在的横向偏移（逻辑像素）和不透明度。
    pub(crate) fn list_shift(&self) -> (f32, f32) {
        if let Some(a) = &self.agents.arrival {
            let share = a.clock.progress();
            let side = if a.forward { 1.0 } else { -1.0 };
            return (((1.0 - share) * side * TRAVEL).round(), share);
        }
        let dx = self.agents.swipe.map_or(0.0, |s| s.dx);
        if dx == 0.0 {
            return (0.0, 1.0);
        }
        let dx = dx.clamp(-TRAVEL, TRAVEL);
        (dx.round(), 1.0 - 0.7 * (dx.abs() / TRAVEL))
    }

    /// 切换工作区途中的窗口底色：从上一个工作区的过渡到 `tint`。
    pub(crate) fn swipe_tint(&self, tint: Tint) -> Tint {
        match &self.agents.arrival {
            Some(Arrival {
                from: Some(from),
                clock,
                ..
            }) => from.between(&tint, clock.progress()),
            _ => tint,
        }
    }
}
