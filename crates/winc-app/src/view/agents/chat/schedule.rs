//! 常驻入口在发送键左侧。待发消息和时间选择共用一行。
use super::*;
use crate::app::agents::chat::schedule::Action;

pub(super) fn toolbar(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    view: &ChatView,
    right: f32,
    bar: Rect,
) -> f32 {
    if app.is_remote_window()
        || view.media.annotating()
        || !winc_agent::tree::is_local(paint.address)
    {
        return right;
    }
    let panel = app.schedule_panel(paint.address, view);
    let highlighted = panel
        .as_ref()
        .is_some_and(|p| p.open || p.current.is_some() || p.can_resume);
    let label = if panel.as_ref().is_some_and(|p| p.can_resume) && bar.w > 500. {
        t!("agents-schedule-retry")
    } else {
        t!("agents-schedule-button")
    };
    let width = frame.measure(Font::ui(app.fonts.ui_small), label).ceil() + 14.;
    if right - width < bar.x + 36. {
        return right;
    }
    let rect = Rect::new(right - width, bar.y + (bar.h - 24.) * 0.5 - 1., width, 24.);
    chip(app, frame, paint, rect, label, Action::Toggle, highlighted);
    rect.x - 4.
}

fn chip(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    rect: Rect,
    label: &str,
    action: Action,
    primary: bool,
) {
    let p = &paint.palette;
    let hover = button(app, rect, paint.target(ChatPart::Schedule(action)));
    if hover || primary {
        frame.rect_clipped(
            rect,
            7.,
            if hover {
                paint.chrome.wash2
            } else {
                p.accent.alpha(0.10)
            },
            rect,
        );
    }
    let color = if primary {
        p.accent
    } else if hover {
        p.text
    } else {
        p.text_muted
    };
    let x = rect.x + ((rect.w - frame.measure(Font::ui(app.fonts.ui_small), label)) / 2.).max(0.);
    ui_text_small(frame, app, x, rect, label, color, rect);
}

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    view: &ChatView,
    column: Rect,
    top: f32,
) -> f32 {
    if view.media.annotating() || column.w < 154. || top - column.y < 46. {
        return top;
    }
    let Some(panel) = app.schedule_panel(paint.address, view) else {
        return top;
    };
    let mut actions = Vec::new();
    let delay;
    let caption;
    if panel.open {
        caption = t!("agents-schedule-hint").to_owned();
        delay = format!("{} ↻", t!("agents-schedule-after", minutes = panel.minutes));
        actions.push((Action::Queue, t!("agents-schedule-queue")));
        actions.push((Action::Delay, delay.as_str()));
        actions.push((Action::Later, t!("agents-schedule-delay")));
        if panel.can_resume {
            actions.push((Action::Resume, t!("agents-schedule-resume")));
        }
    } else if let Some((id, label)) = panel.current {
        caption = label;
        if panel.multiple {
            actions.push((Action::Next, t!("agents-schedule-next")));
        }
        actions.push((Action::Now(id), t!("agents-schedule-now")));
        actions.push((Action::Cancel(id), t!("agents-schedule-cancel")));
    } else {
        return top;
    }
    let small = Font::ui(app.fonts.ui_small);
    let row = Rect::new(column.x, top - 30., column.w, 24.);
    let mut right = row.right();
    let width = actions
        .iter()
        .map(|(_, text)| frame.measure(small, text).ceil() + 16.)
        .sum::<f32>();
    let compact = width > row.w;
    let count = actions.len();
    for (action, label) in actions.into_iter().rev() {
        let label = if compact {
            match action {
                Action::Queue => t!("agents-schedule-button"),
                Action::Resume => t!("agents-schedule-continue"),
                Action::Next => "›",
                _ => label,
            }
        } else {
            label
        };
        let width = if compact {
            row.w / count as f32
        } else {
            frame.measure(small, label).ceil() + 16.
        };
        let rect = Rect::new(right - width, row.y, width - 2., row.h);
        chip(
            app,
            frame,
            paint,
            rect,
            label,
            action,
            matches!(action, Action::Queue | Action::Now(_) | Action::Resume),
        );
        right -= width;
    }
    if !panel.open && right - row.x < 100. && top - column.y > 68. {
        let line = Rect::new(row.x, row.y - 22., row.w, 22.);
        let caption = truncate_text(frame, small, &caption, line.w - 4.);
        ui_text_small(
            frame,
            app,
            line.x + 2.,
            line,
            &caption,
            paint.palette.text_muted,
            line,
        );
        return line.y - 2.;
    }
    if right - row.x > 40. {
        let caption = truncate_text(frame, small, &caption, right - row.x - 8.);
        ui_text_small(
            frame,
            app,
            row.x + 2.,
            row,
            &caption,
            paint.palette.text_muted,
            row,
        );
    }
    row.y - 3.
}
