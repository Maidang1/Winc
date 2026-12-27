//! 输入区上方的会话任务列表与后台任务面板。收起后继续显示运行中数量、当前步骤及完成数。
use super::*;
use crate::app::agents::chat::TaskPanel;
use winc_agent::transcript::{BackgroundTaskState, TaskStatus};

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    tasks: &mut TaskPanel,
    column: Rect,
    top: f32,
) -> f32 {
    tasks.bounds = Rect::default();
    let has_plan = !tasks.rows.is_empty();
    let has_bg = !tasks.background.is_empty();
    if tasks.hidden || (!has_plan && !has_bg) || top - column.y < 88. || column.w < 172. {
        return top;
    }
    let p = &paint.palette;
    let ok_color = super::super::AgentColors::of(p).ok;
    let small = Font::ui(app.fonts.ui_small);
    let done = tasks
        .rows
        .iter()
        .filter(|r| r.status == TaskStatus::Done)
        .count();
    let active = tasks
        .rows
        .iter()
        .position(|r| r.status == TaskStatus::Active);
    let all = has_plan && done == tasks.rows.len();

    let bg_running = tasks
        .background
        .iter()
        .filter(|t| t.state == BackgroundTaskState::Running)
        .count();
    let bg_done = tasks
        .background
        .iter()
        .filter(|t| t.state == BackgroundTaskState::Done)
        .count();
    let bg_active = tasks
        .background
        .iter()
        .find(|t| t.state == BackgroundTaskState::Running);

    enum RowKind<'a> {
        Bg {
            idx: usize,
            state: BackgroundTaskState,
            badge: String,
            jumpable: bool,
        },
        Divider,
        Plan {
            state: TaskStatus,
            wrap: Vec<&'a str>,
        },
    }

    let mut rows = Vec::new();
    let mut height = 0.;
    let mut reveal = 0.;
    if !tasks.folded {
        // 后台任务优先排在上面，运行中的排在最前。
        let mut bg_order: Vec<usize> = (0..tasks.background.len()).collect();
        bg_order.sort_by_key(|&i| match tasks.background[i].state {
            BackgroundTaskState::Running => 0,
            BackgroundTaskState::Failed => 1,
            BackgroundTaskState::Done => 2,
            BackgroundTaskState::Canceled => 3,
        });
        for idx in bg_order {
            let task = &tasks.background[idx];
            if task.state == BackgroundTaskState::Running && reveal == 0. {
                reveal = height;
            }
            let badge = match task.state {
                BackgroundTaskState::Running => t!("agents-bg-task-running").to_owned(),
                BackgroundTaskState::Done => task
                    .duration
                    .clone()
                    .unwrap_or_else(|| t!("agents-bg-task-done").to_owned()),
                BackgroundTaskState::Failed => match task.exit_code {
                    Some(code) => format!("{} ({code})", t!("agents-bg-task-failed")),
                    None => t!("agents-bg-task-failed").to_owned(),
                },
                BackgroundTaskState::Canceled => t!("agents-bg-task-canceled").to_owned(),
            };
            let h = 28.;
            rows.push((
                height,
                h,
                RowKind::Bg {
                    idx,
                    state: task.state,
                    badge,
                    jumpable: task.item_index.is_some(),
                },
            ));
            height += h;
        }
        if has_bg && has_plan {
            rows.push((height, 9., RowKind::Divider));
            height += 9.;
        }
        for (i, task) in tasks.rows.iter().enumerate() {
            if bg_running == 0 && Some(i) == active {
                reveal = height;
            }
            let wrap =
                winc_layout::wrap_text(&task.title, column.w - 54., |s| frame.measure(small, s));
            let h = 18. * wrap.len().max(1) as f32 + 9.;
            rows.push((
                height,
                h,
                RowKind::Plan {
                    state: task.status,
                    wrap,
                },
            ));
            height += h;
        }
    }
    let room = height.min(184.).min((top - column.y - 84.).max(0.));
    let h = 36. + room + if room > 0. { 10. } else { 0. };
    let card = Rect::new(column.x, top - h - 9., column.w, h);
    tasks.bounds = card;
    raised(frame, paint, card, 12., paint.chrome.line, column);
    button(app, card, paint.target(ChatPart::TasksSurface));
    let head = Rect::new(card.x, card.y, card.w - 36., 36.);
    let hover = button(app, head, paint.target(ChatPart::FoldTasks));
    let ink = if hover { p.text } else { p.text_muted };
    let mid = head.y + 18.;
    icons::chevron(
        frame,
        (head.x + 16., mid),
        7.,
        if tasks.folded {
            Direction::Right
        } else {
            Direction::Down
        },
        ink,
        head,
    );
    let label = if !has_plan {
        t!("agents-bg-tasks-title")
    } else if all && bg_running == 0 {
        t!("agents-tasks-done")
    } else {
        t!("agents-tasks-title")
    };
    let mut title_end = ui_text_small(frame, app, head.x + 30., head, label, p.text, head);
    if has_plan && bg_running > 0 {
        let pill_text = t!("agents-bg-tasks-running", count = bg_running);
        let pill_w = frame.measure(small, &pill_text).ceil() + 12.;
        let pill = Rect::new(title_end + 8., mid - 9., pill_w, 18.);
        if pill.right() < head.right() - 80. {
            frame.rect_clipped(pill, 9., p.accent.alpha(0.12), head);
            ui_text_small(frame, app, pill.x + 6., pill, &pill_text, p.accent, pill);
            title_end = pill.right();
        }
    }
    let count = if !has_plan {
        if bg_running > 0 {
            t!("agents-bg-tasks-running", count = bg_running)
        } else {
            format!("{bg_done}/{}", tasks.background.len())
        }
    } else {
        format!("{done}/{}", tasks.rows.len())
    };
    let start = head.right() - frame.measure(small, &count) - 6.;
    let count_color = if !has_plan {
        if bg_running > 0 { p.accent } else { ink }
    } else if all {
        p.accent
    } else {
        ink
    };
    ui_text_small(frame, app, start, head, &count, count_color, head);
    let mut right_limit = start;
    if has_plan {
        let track = Rect::new(start - 75., mid - 2., 62., 4.);
        if track.x > title_end + 12. {
            frame.rect_clipped(track, 2., paint.chrome.wash2, head);
            if done > 0 {
                frame.rect_clipped(
                    Rect::new(
                        track.x,
                        track.y,
                        track.w * done as f32 / tasks.rows.len() as f32,
                        4.,
                    ),
                    2.,
                    p.accent,
                    head,
                );
            }
            right_limit = track.x;
        }
    }
    if tasks.folded && right_limit > title_end + 56. {
        let preview = bg_active
            .map(|t| t.title.as_str())
            .or_else(|| active.map(|i| tasks.rows[i].title.as_str()));
        if let Some(text) = preview {
            let title = truncate_text(frame, small, text, right_limit - title_end - 22.);
            ui_text_small(frame, app, title_end + 12., head, &title, ink, head);
        }
    }
    let close = Rect::new(card.right() - 32., card.y + 6., 24., 24.);
    if button(app, close, paint.target(ChatPart::HideTasks)) {
        frame.rect_clipped(close, 6., paint.chrome.wash2, card);
    }
    icons::close(frame, center(close), 8., ink, card);
    if room <= 0. {
        return card.y;
    }
    let list = Rect::new(card.x, head.bottom() + 2., card.w, room);
    tasks.max_scroll = (height - room).max(0.);
    if tasks.reveal {
        tasks.scroll = (reveal - 28.).max(0.);
        tasks.reveal = false;
    }
    tasks.scroll = tasks.scroll.min(tasks.max_scroll);
    for (y, h, kind) in rows {
        let row = Rect::new(
            list.x + 6.,
            list.y + y - tasks.scroll.round(),
            list.w - 12.,
            h,
        );
        if row.intersect(list).h <= 0. {
            continue;
        }
        match kind {
            RowKind::Divider => {
                frame.rect_clipped(
                    Rect::new(row.x + 8., row.y + 4., (row.w - 16.).max(0.), 1.),
                    0.,
                    paint.chrome.line,
                    list,
                );
            }
            RowKind::Bg {
                idx,
                state,
                badge,
                jumpable,
            } => {
                let hovered = jumpable
                    && button(
                        app,
                        row.intersect(list),
                        paint.target(ChatPart::JumpBackgroundTask(idx)),
                    );
                if state == BackgroundTaskState::Running {
                    frame.rect_clipped(
                        row,
                        6.,
                        p.accent.alpha(if hovered { 0.14 } else { 0.08 }),
                        list,
                    );
                } else if hovered {
                    frame.rect_clipped(row, 6., paint.chrome.wash, list);
                }
                let x = row.x + 13.;
                let cy = row.y + row.h / 2.;
                let badge_color = match state {
                    BackgroundTaskState::Running => {
                        let turn = if cfg!(test) || !app.animations_on() {
                            0.0
                        } else {
                            icons::spin_turn()
                        };
                        icons::spinner(frame, (x, cy), 4.5, turn, p.accent, list);
                        app.note_agent_spinner(row, list);
                        p.accent
                    }
                    BackgroundTaskState::Done => {
                        icons::check(frame, (x, cy), 10., ok_color, list);
                        p.text_muted
                    }
                    BackgroundTaskState::Failed => {
                        icons::error(frame, (x, cy), p.error, list);
                        p.error
                    }
                    BackgroundTaskState::Canceled => {
                        icons::close(frame, (x, cy), 7., p.text_dim, list);
                        p.text_dim
                    }
                };
                let task = &tasks.background[idx];
                let raw_title = if !task.title.is_empty() {
                    task.title.as_str()
                } else if !task.detail.is_empty() {
                    task.detail.as_str()
                } else {
                    task.id.rsplit('/').next().unwrap_or(task.id.as_str())
                };
                let badge_w = frame.measure(small, &badge).ceil();
                let badge_x = row.right() - badge_w - 8.;
                let title_room = (badge_x - (row.x + 28.) - 10.).max(0.);
                let shown = truncate_text(frame, small, raw_title, title_room);
                let title_color = if state == BackgroundTaskState::Running {
                    p.text
                } else {
                    p.text_muted
                };
                ui_text_small(frame, app, row.x + 28., row, &shown, title_color, list);
                ui_text_small(frame, app, badge_x, row, &badge, badge_color, list);
            }
            RowKind::Plan { state, wrap } => {
                let x = row.x + 13.;
                let cy = row.y + 13.;
                let dot = Rect::new(x - 5., cy - 5., 10., 10.);
                let color = match state {
                    TaskStatus::Done => {
                        icons::check(frame, (x, cy), 10., p.accent, list);
                        p.text_dim
                    }
                    TaskStatus::Active => {
                        frame.rect_clipped(row, 6., p.accent.alpha(0.09), list);
                        frame.rect_clipped(dot, 5., p.accent, list);
                        p.text
                    }
                    TaskStatus::Pending => {
                        draw_rounded_border(frame, dot, 5., p.text_dim, list);
                        p.text_muted
                    }
                };
                for (n, line) in wrap.iter().enumerate() {
                    let r = Rect::new(row.x + 28., row.y + 4. + n as f32 * 18., row.w - 32., 18.);
                    ui_text_small(frame, app, r.x, r, line, color, list);
                }
            }
        }
    }
    if tasks.max_scroll > 0. {
        let size = (room * room / height).max(10.).min(room);
        let y = list.y + (room - size) * tasks.scroll / tasks.max_scroll;
        frame.rect_clipped(
            Rect::new(card.right() - 6., y, 3., size),
            1.5,
            p.text_dim.alpha(0.5),
            list,
        );
    }
    card.y
}
