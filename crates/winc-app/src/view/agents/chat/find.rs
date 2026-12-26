use super::*;
use crate::app::agents::chat::find::Find;
use crate::view::fields;

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    find: &mut Find,
    area: Rect,
) {
    let p = &*paint.palette;
    let width = (area.w - 16.).min(390.);
    let bar = Rect::new(area.right() - width - 8., area.y + 4., width, 32.);
    raised(frame, paint, bar, 9., paint.chrome.line, area);
    button(app, bar, paint.target(ChatPart::FindField));
    let mut right = bar.right() - 4.;
    for (part, dir) in [
        (ChatPart::FindClose, None),
        (ChatPart::FindStep(false), Some(Direction::Down)),
        (ChatPart::FindStep(true), Some(Direction::Up)),
    ] {
        if right - bar.x < 100. && dir.is_some() {
            continue;
        }
        let rect = Rect::new(right - 25., bar.y + 4., 24., 24.);
        let hover = button(app, rect, paint.target(part));
        if hover {
            frame.rect_clipped(rect, 6., paint.chrome.wash2, bar);
        }
        let color = if hover { p.text } else { p.text_muted };
        if let Some(d) = dir {
            icons::chevron(frame, center(rect), 8., d, color, bar);
        } else {
            icons::close(frame, center(rect), 10., color, bar);
        }
        right = rect.x;
    }
    if !find.field.text().is_empty() && right - bar.x > 108. {
        let count = format!(
            "{}/{}",
            (find.index + 1).min(find.hits.len()),
            find.hits.len()
        );
        right -= frame.measure(Font::ui(app.fonts.ui_small), &count) + 10.;
        ui_text_small(frame, app, right, bar, &count, p.text_muted, bar);
    }
    let input = Rect::new(bar.x + 10., bar.y + 1., (right - bar.x - 16.).max(1.), 30.);
    let focused = app.focus == crate::app::Focus::AgentChat && !app.panes.drawing_background;
    if let Some(caret) = fields::draw_form_field(
        app,
        frame,
        input,
        &mut find.field,
        t!("agents-chat-find"),
        focused,
    ) {
        app.ime.cursor = Some(caret);
    }
}
