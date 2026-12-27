use super::*;
use crate::app::agents::chat::children::{Action, Preview};

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    p: &mut Preview,
    column: Rect,
    top: f32,
) -> f32 {
    p.bounds = Rect::default();
    let Some((header, multiple, split)) = p.header() else {
        return top;
    };
    if top - column.y < 72. || column.w < 130. {
        return top;
    }
    let h = if p.open() {
        ((top - column.y) * 0.38).clamp(44., 210.)
    } else {
        0.
    };
    let bar = Rect::new(column.x, top - h - 32., column.w, 28.);
    let palette = &paint.palette;
    frame.rect_clipped(bar, 7., paint.chrome.wash, bar);
    let mut right = bar.x + bar.w;
    let small = Font::ui(app.fonts.ui_small);
    for (show, action, label) in [
        (multiple, Action::Next, t!("agents-child-next")),
        (split, Action::Split, t!("agents-child-split")),
    ] {
        if !show {
            continue;
        }
        let w = frame.measure(small, label) + 16.;
        if right - w < bar.x + 75. {
            continue;
        }
        right -= w;
        let rect = Rect::new(right, bar.y, w, bar.h);
        if button(app, rect, paint.target(ChatPart::Child(action))) {
            frame.rect_clipped(rect, 6., paint.chrome.wash2, bar);
        }
        ui_text_small(frame, app, right + 8., rect, label, palette.accent, rect);
    }
    let title = Rect::new(bar.x, bar.y, right - bar.x, bar.h);
    let hover = button(app, title, paint.target(ChatPart::Child(Action::Toggle)));
    let text = truncate_text(
        frame,
        small,
        &format!("{}  {header}", if p.open() { "⌄" } else { "›" }),
        title.w - 16.,
    );
    ui_text_small(
        frame,
        app,
        title.x + 8.,
        title,
        &text,
        if hover { palette.accent } else { palette.text },
        title,
    );
    if p.open() {
        let area = Rect::new(column.x, bar.y + bar.h, column.w, h);
        p.bounds = area;
        let line_h = app.fonts.ui_small + 8.;
        let key = (area.w, small.size);
        if p.wrap_key != Some(key) {
            p.wrapped.clear();
            if p.lines.is_empty() {
                p.wrapped.push(t!("agents-chat-loading").to_string());
            }
            for line in &p.lines {
                p.wrapped.extend(
                    winc_layout::wrap_text(line, area.w - 20., |s| frame.measure(small, s))
                        .into_iter()
                        .map(|s| s.to_owned()),
                );
            }
            p.wrap_key = Some(key);
        }
        let rows = &p.wrapped;
        p.max_scroll = (rows.len() as f32 * line_h - h).max(0.);
        p.scroll = p.scroll.clamp(0., p.max_scroll);
        for (i, s) in rows.iter().enumerate().skip((p.scroll / line_h) as usize) {
            let y = area.y + i as f32 * line_h - p.scroll;
            if y >= area.y + h {
                break;
            }
            let row = Rect::new(area.x, y, area.w, line_h);
            ui_text_small(
                frame,
                app,
                row.x + 8.,
                row,
                s,
                if s.starts_with('›') {
                    palette.accent
                } else {
                    palette.text_muted
                },
                area,
            );
        }
    }
    bar.y - 4.
}
