//! 固定搜索栏和操作栏，中间的变高行列表独立滚动。
use super::*;
use crate::app::Focus;
use crate::app::agents::chat::picker::{Kind, Picker};
use crate::view::fields;
use winc_agent::transcript::ChatAgent;

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    picker: &mut Picker,
    anchor: Rect,
) {
    let p = &paint.palette;
    let chrome = &paint.chrome;
    let area = app.layout.editor.inset(5.0, 5.0);
    let model = picker.kind == Kind::Model;
    let width = area.w.min(match picker.kind {
        Kind::Model => 340.,
        Kind::Effort => 200.,
        _ => 372.,
    });
    let header = 36.;
    let compact = crate::app::agents::chat::controls::compact_supported(picker.agent);
    let more = matches!(
        picker.agent,
        ChatAgent::Codex | ChatAgent::Pi | ChatAgent::Omp
    ) || (!picker.loading && picker.rows.iter().all(|r| r.checked));
    let footer = match (model && more, model && compact) {
        (false, false) => 0.,
        (true, true) => 70.,
        _ => 39.,
    };
    let bottom = (anchor.y - 6.)
        .max(area.y + header + footer + 36.)
        .min(area.bottom());
    let small = Font::ui(app.fonts.ui_small);
    let title = Font::ui(app.fonts.ui).weight(FontWeight::MEDIUM);
    let mono = Font::mono((app.fonts.ui_small - 1.).max(10.));
    let detail_w = (width - 45.).max(1.);
    let mut height = 4.;
    let mut rows = Vec::with_capacity(picker.matches.len());
    for &index in &picker.matches {
        let entry = &picker.rows[index];
        let mut lines = if entry.detail.is_empty() {
            Vec::new()
        } else {
            winc_layout::wrap_text(&entry.detail, detail_w, |s| frame.measure(small, s))
        };
        lines.truncate(3);
        let h = 30. + 16. * lines.len() as f32;
        rows.push((index, height, h, lines));
        height += h;
    }
    height = (height + 4.).max(40.);
    let viewport = height
        .min(if model { 342. } else { 300. })
        .min((bottom - area.y - header - footer).max(1.));
    let h = header + viewport + footer;
    let x = anchor.x.min(area.right() - width).max(area.x);
    let card = Rect::new(x, bottom - h, width, h);
    picker.bounds = card;
    raised(frame, paint, card, 11., chrome.line, area);
    button(app, card, paint.target(ChatPart::PickerSurface));
    let list = Rect::new(x, card.y + header, width, viewport);
    {
        let label = match picker.kind {
            Kind::Model => t!("agents-chat-picker-search"),
            Kind::Timeline => t!("agents-action-agenttimeline"),
            Kind::Archive => t!("agents-history-search"),
            Kind::History => t!("agents-chat-history"),
            Kind::Effort => t!("agents-chat-effort"),
            _ => t!("agents-chat-commands"),
        };
        icons::search(frame, (x + 17., card.y + 18.), 0.86, p.text_dim, card);
        let input = Rect::new(x + 30., card.y + 3., (width - 40.).max(1.), 30.);
        let focused = app.focus == Focus::AgentChat && !app.panes.drawing_background;
        if let Some(caret) =
            fields::draw_form_field(app, frame, input, &mut picker.field, label, focused)
        {
            app.ime.cursor = Some(caret);
        }
        frame.rect_clipped(Rect::new(x, list.y - 1., width, 1.), 0., chrome.line, card);
    }
    picker.max_scroll = (height - viewport).max(0.);
    if picker.reveal
        && let Some((_, y, h, _)) = rows.get(picker.selected)
    {
        picker.scroll = picker.scroll.max(y + h + 4. - viewport).min(y - 4.);
        picker.reveal = false;
    }
    picker.scroll = picker.scroll.clamp(0., picker.max_scroll);
    if rows.is_empty() {
        let hint = if picker.loading && matches!(picker.kind, Kind::Archive | Kind::Timeline) {
            t!("agents-loading-output")
        } else if picker.loading {
            t!("agents-chat-picker-loading")
        } else if picker.kind == Kind::History && picker.field.text().is_empty() {
            t!("agents-chat-history-empty")
        } else {
            t!("agents-chat-picker-empty")
        };
        ui_text_small(frame, app, x + 14., list, hint, p.text_dim, list);
    }
    let (mx, my) = app.mouse();
    for (at, (index, y, h, lines)) in rows.into_iter().enumerate() {
        let row = Rect::new(x + 5., list.y + y - picker.scroll.round(), width - 10., h);
        let clip = row.intersect(list);
        if clip.h <= 0. {
            continue;
        }
        let entry = &picker.rows[index];
        let hovered = button(app, clip, paint.target(ChatPart::PickerRow(index)));
        if hovered
            || (picker.selected == at
                && (!list.contains(mx, my) || !picker.field.text().is_empty()))
        {
            frame.rect_clipped(row, 7., chrome.wash2, list);
        }
        let top = Rect::new(row.x, row.y + 2., row.w, 24.);
        if entry.checked {
            icons::check(frame, (row.x + 14., top.y + 12.), 10., p.text, clip);
        }
        let left = row.x
            + if matches!(picker.kind, Kind::Model | Kind::Effort) {
                28.
            } else {
                10.
            };
        let right = row.right() - 8.;
        let room = (right - left).max(0.);
        let mut title_w = room;
        if !entry.id.is_empty() && room > 100. {
            let id = truncate_text(frame, mono, &entry.id, room * 0.49);
            let w = frame.measure(mono, &id);
            frame.text(
                mono,
                (right - w, ui_baseline(app, top, mono.size)),
                &id,
                p.text_dim,
                clip,
            );
            title_w -= w + 9.;
        }
        let text = truncate_text(frame, title, &entry.title, title_w);
        frame.text(
            title,
            (left, ui_baseline(app, top, title.size)),
            &text,
            p.text,
            clip,
        );
        for (i, line) in lines.into_iter().enumerate() {
            let rect = Rect::new(left, row.y + 24. + 16. * i as f32, detail_w, 16.);
            ui_text_small(frame, app, left, rect, line, p.text_muted, clip);
        }
    }
    if footer > 0. {
        frame.rect_clipped(
            Rect::new(x, list.bottom(), width, 1.),
            0.,
            chrome.line,
            card,
        );
        for (i, (part, label)) in [
            (
                ChatPart::MoreModels,
                t!("agents-chat-picker-more", name = picker.agent.label()).as_str(),
            ),
            (ChatPart::Compact, t!("agents-chat-picker-compact")),
        ]
        .into_iter()
        .filter(|(part, _)| {
            if *part == ChatPart::MoreModels {
                more
            } else {
                compact
            }
        })
        .enumerate()
        {
            let row = Rect::new(
                x + 5.,
                list.bottom() + 4. + 31. * i as f32,
                width - 10.,
                31.,
            );
            if button(app, row, paint.target(part)) {
                frame.rect_clipped(row, 7., chrome.wash2, card);
            }
            let mid = (row.x + 14., row.y + 15.);
            if part == ChatPart::MoreModels {
                icons::terminal(frame, mid, p.text_muted, card);
            } else {
                icons::layers(frame, mid, p.text_muted, card);
            }
            ui_text(frame, app, row.x + 28., row, label, p.text, card);
        }
    }
}
