//! 输入区上方的会话任务列表。收起后继续显示当前步骤及完成数。
use super::*;
use crate::app::agents::chat::TaskPanel;
use winc_agent::transcript::TaskStatus;

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    tasks: &mut TaskPanel,
    column: Rect,
    top: f32,
) -> f32 {
    tasks.bounds = Rect::default();
    if tasks.hidden || tasks.rows.is_empty() || top - column.y < 88. || column.w < 172. {
        return top;
    }
    let p = &paint.palette;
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
    let all = done == tasks.rows.len();
    let mut lines = Vec::new();
    let mut height = 0.;
    let mut reveal = 0.;
    if !tasks.folded {
        for (i, task) in tasks.rows.iter().enumerate() {
            if Some(i) == active {
                reveal = height;
            }
            let wrap =
                winc_layout::wrap_text(&task.title, column.w - 54., |s| frame.measure(small, s));
            let h = 18. * wrap.len().max(1) as f32 + 9.;
            lines.push((task.status, height, h, wrap));
            height += h;
        }
    }
    let room = height.min(153.).min((top - column.y - 84.).max(0.));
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
    let label = if all {
        t!("agents-tasks-done")
    } else {
        t!("agents-tasks-title")
    };
    let end = ui_text_small(frame, app, head.x + 30., head, label, p.text, head);
    let count = format!("{done}/{}", tasks.rows.len());
    let start = head.right() - frame.measure(small, &count) - 6.;
    ui_text_small(
        frame,
        app,
        start,
        head,
        &count,
        if all { p.accent } else { ink },
        head,
    );
    let track = Rect::new(start - 75., mid - 2., 62., 4.);
    if track.x > end + 12. {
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
    }
    if tasks.folded
        && let Some(i) = active
        && track.x > end + 66.
    {
        let title = truncate_text(frame, small, &tasks.rows[i].title, track.x - end - 26.);
        ui_text_small(frame, app, end + 12., head, &title, ink, head);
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
    for (state, y, h, wrap) in lines {
        let row = Rect::new(
            list.x + 6.,
            list.y + y - tasks.scroll.round(),
            list.w - 12.,
            h,
        );
        if row.intersect(list).h <= 0. {
            continue;
        }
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
