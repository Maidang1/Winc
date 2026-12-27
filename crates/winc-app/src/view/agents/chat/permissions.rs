//! 权限选择与审批共用一张卡片。保留命令全文、明确选中项，提交按钮单独确认。
use super::*;
use crate::app::agents::chat::controls::permission_label;
use crate::app::agents::chat::permissions::{Dialog, mode};

fn option_text(raw: &str, modes: bool) -> (&str, &str) {
    if modes && let Some(id) = mode(raw) {
        let detail = match id {
            "auto" => t!("agents-perm-auto-info"),
            "bypassPermissions" => t!("agents-perm-full-info"),
            "read-only" => t!("agents-perm-read-info"),
            _ => t!("agents-perm-ask-info"),
        };
        return (permission_label(id), detail);
    }
    match raw {
        "Yes, proceed (y)" | "Yes" => (t!("agents-perm-allow"), ""),
        "No, and tell Codex what to do differently (esc)" | "No" => (t!("agents-perm-deny"), ""),
        _ => (raw, ""),
    }
}

pub(super) fn draw(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &Paint<'_>,
    dialog: &mut Dialog,
    anchor: Rect,
) {
    let area = app.layout.editor;
    let p = &paint.palette;
    let chrome = &paint.chrome;
    let small = Font::ui(app.fonts.ui_small);
    let medium = Font::ui(app.fonts.ui).weight(FontWeight::MEDIUM);
    let screen = dialog.screen.as_ref();
    let modes = screen.is_some_and(|s| s.modes);
    let busy = dialog.busy();
    let w = (area.w - 16.).clamp(1., if modes { 390. } else { 530. });
    let content_w = (w - 62.).max(1.);
    let body = match (screen, dialog.error) {
        (_, Some(err)) => err,
        (None, _) => t!("agents-perm-load"),
        (Some(s), _) if !s.modes => s.body.as_str(),
        _ => "",
    };
    let mut lines = Vec::new();
    for line in body.lines() {
        lines.extend(winc_layout::wrap_text(line, (w - 40.).max(1.), |s| {
            frame.measure(small, s)
        }));
    }
    let longer = lines.len() > 5;
    if !dialog.expanded {
        lines.truncate(5);
    }
    let body_h = if lines.is_empty() {
        0.
    } else {
        lines.len() as f32 * 18. + 12. + if longer { 24. } else { 0. }
    };
    let mut y = body_h;
    let mut rows = Vec::new();
    if let Some(s) = screen {
        for (i, raw) in s.options.iter().enumerate() {
            let (title, detail) = option_text(raw, s.modes);
            let labels = winc_layout::wrap_text(title, content_w, |s| frame.measure(medium, s));
            let detail = if detail.is_empty() {
                Vec::new()
            } else {
                winc_layout::wrap_text(detail, content_w, |s| frame.measure(small, s))
            };
            let h = labels.len() as f32 * 20. + detail.len() as f32 * 17. + 16.;
            rows.push((i, y, h, labels, detail));
            y += h + 2.;
        }
    }
    let visible = y.min((area.h - 116.).clamp(1., 470.));
    let h = visible + 100.;
    let x = (anchor.right() - w)
        .min(area.right() - w - 8.)
        .max(area.x + 8.);
    let bottom = (anchor.y - 8.).max(area.y + 8. + h).min(area.bottom() - 8.);
    let card = Rect::new(x, bottom - h, w, h);
    dialog.bounds = card;
    button(app, area, paint.target(ChatPart::PermissionClose));
    raised(frame, paint, card, 14., chrome.line, area);
    button(app, card, paint.target(ChatPart::PermissionSurface));
    let head = Rect::new(x, card.y, w, 44.);
    icons::shield_check(
        frame,
        (x + 22., head.y + 22.),
        if modes { p.accent } else { chrome.need },
        card,
    );
    let heading = if busy && screen.is_some() {
        t!("agents-perm-verify")
    } else if modes || (!dialog.prompt() && screen.is_none()) {
        t!("agents-perm-title")
    } else {
        t!("agents-perm-request")
    };
    frame.text(
        medium,
        (x + 40., ui_baseline(app, head, medium.size)),
        heading,
        p.text,
        head,
    );
    let close = Rect::new(card.right() - 35., head.y + 9., 26., 26.);
    if button(app, close, paint.target(ChatPart::PermissionClose)) {
        frame.rect_clipped(close, 7., chrome.wash2, card);
    }
    icons::close(frame, center(close), 8., p.text_muted, card);

    let clip = Rect::new(x + 6., head.bottom(), w - 12., visible);
    dialog.max_scroll = (y - visible).max(0.);
    if dialog.reveal
        && let Some(index) = dialog.focus.or(dialog.selected)
        && let Some((_, top, h, _, _)) = rows.get(index)
    {
        dialog.scroll = dialog.scroll.max(top + h - visible).min(*top);
        dialog.reveal = false;
    }
    dialog.scroll = dialog.scroll.clamp(0., dialog.max_scroll);
    let origin = clip.y - dialog.scroll.round();
    if !lines.is_empty() {
        let box_rect = Rect::new(x + 10., origin, w - 20., body_h - 4.);
        frame.rect_clipped(box_rect, 8., chrome.wash, clip);
        for (n, line) in lines.iter().enumerate() {
            let rect = Rect::new(x + 20., origin + 4. + 18. * n as f32, w - 40., 18.);
            ui_text_small(
                frame,
                app,
                rect.x,
                rect,
                line,
                if dialog.error.is_some() {
                    p.error
                } else {
                    p.text_muted
                },
                clip,
            );
        }
        if longer {
            let r = Rect::new(x + 20., box_rect.bottom() - 25., w - 40., 22.);
            button(
                app,
                r.intersect(clip),
                paint.target(ChatPart::PermissionExpand),
            );
            ui_text_small(
                frame,
                app,
                r.x,
                r,
                if dialog.expanded {
                    t!("agents-perm-less")
                } else {
                    t!("agents-perm-more")
                },
                p.accent,
                clip,
            );
        }
    }
    for (i, top, h, labels, details) in rows {
        let row = Rect::new(x + 8., origin + top, w - 16., h);
        let hit = row.intersect(clip);
        if hit.h <= 0. {
            continue;
        }
        let s = screen.unwrap();
        let raw = &s.options[i];
        let multi = s.multi;
        let toggleable = s.checked.get(i).is_some_and(Option::is_some);
        let interactive = !busy && (!multi || toggleable);
        let hover = interactive && button(app, hit, paint.target(ChatPart::PermissionOption(i)));
        let checked = multi && toggleable && dialog.checked.get(i).copied().unwrap_or(false);
        let focused = multi && toggleable && dialog.focus == Some(i);
        let selected = if multi {
            checked
        } else {
            dialog.selected == Some(i)
        };
        let current = modes && raw.contains("(current)");
        let dangerous = modes && mode(raw) == Some("bypassPermissions");
        if selected || hover || focused {
            frame.rect_clipped(
                row,
                8.,
                if selected {
                    p.accent.alpha(if multi { 0.10 } else { 0.12 })
                } else {
                    chrome.wash2
                },
                clip,
            );
        }
        let cx = row.x + 16.;
        let cy = row.y + 18.;
        if multi {
            if toggleable {
                let box_rect = Rect::new(cx - 6., cy - 6., 12., 12.);
                if checked {
                    frame.rect_clipped(box_rect, 3.5, p.accent_fill, clip);
                    icons::check(frame, (cx, cy), 9., p.text_on_accent, clip);
                } else {
                    draw_rounded_border(frame, box_rect, 3.5, p.text_dim, clip);
                }
            }
        } else if selected || (dialog.selected.is_none() && current) {
            icons::check(frame, (cx, cy), 11., p.accent, clip);
        } else {
            draw_rounded_border(
                frame,
                Rect::new(cx - 5., cy - 5., 10., 10.),
                5.,
                p.text_dim,
                clip,
            );
        }
        let text_color = if multi && !toggleable {
            p.text_muted
        } else if dangerous {
            chrome.need
        } else {
            p.text
        };
        let mut y = row.y + 8.;
        for text in labels {
            let r = Rect::new(row.x + 32., y, content_w, 20.);
            frame.text(
                medium,
                (r.x, ui_baseline(app, r, medium.size)),
                text,
                text_color,
                clip,
            );
            y += 20.;
        }
        for text in details {
            let r = Rect::new(row.x + 32., y, content_w, 17.);
            ui_text_small(frame, app, r.x, r, text, p.text_muted, clip);
            y += 17.;
        }
    }
    if dialog.max_scroll > 0. {
        let size = (visible * visible / y).max(10.).min(visible);
        frame.rect_clipped(
            Rect::new(
                card.right() - 6.,
                clip.y + (visible - size) * dialog.scroll / dialog.max_scroll,
                3.,
                size,
            ),
            1.5,
            p.text_dim.alpha(0.5),
            card,
        );
    }
    frame.rect_clipped(
        Rect::new(x, card.bottom() - 50., w, 1.),
        0.,
        chrome.line,
        card,
    );
    let foot = card.bottom() - 40.;
    let danger = modes
        && dialog
            .selected
            .is_some_and(|i| mode(&screen.unwrap().options[i]) == Some("bypassPermissions"));
    let submit = if dialog.error.is_some() {
        t!("agents-perm-retry")
    } else if danger {
        t!("agents-perm-full")
    } else {
        t!("agents-perm-select")
    };
    let width = (frame.measure(small, submit) + 26.).max(68.).min(w * 0.45);
    let ok = Rect::new(card.right() - 12. - width, foot, width, 29.);
    let cancel = Rect::new(ok.x - 74., foot, 68., 29.);
    let terminal = Rect::new(x + 12., foot, (cancel.x - x - 18.).max(0.), 29.);
    let enabled = !busy && (dialog.can_submit() || dialog.error.is_some());
    let primary = if dialog.error.is_some() {
        ChatPart::PermissionRetry
    } else {
        ChatPart::PermissionSubmit
    };
    let hover = enabled && button(app, ok, paint.target(primary));
    let fill = if !enabled {
        chrome.wash2
    } else if danger {
        p.error
    } else if hover {
        p.accent_fill.alpha(0.85)
    } else {
        p.accent_fill
    };
    frame.rect_clipped(ok, 8., fill, card);
    let submit_width = frame.measure(small, submit);
    ui_text_small(
        frame,
        app,
        ok.x + (ok.w - submit_width) / 2.,
        ok,
        submit,
        if enabled {
            p.text_on_accent
        } else {
            p.text_dim
        },
        ok,
    );
    if screen.is_some() && !busy {
        let label = t!("agents-perm-cancel");
        let cancel_width = frame.measure(small, label);
        let hover = button(app, cancel, paint.target(ChatPart::PermissionCancel));
        frame.rect_clipped(
            cancel,
            8.,
            if hover { chrome.wash2 } else { chrome.wash },
            card,
        );
        ui_text_small(
            frame,
            app,
            cancel.x + (cancel.w - cancel_width) / 2.,
            cancel,
            label,
            p.text,
            cancel,
        );
    }
    if terminal.w > 10. && !busy {
        let hover = button(app, terminal, paint.target(ChatPart::PermissionTerminal));
        ui_text_small(
            frame,
            app,
            terminal.x + 3.,
            terminal,
            t!("agents-chat-open-terminal"),
            if hover { p.accent } else { p.text_muted },
            terminal,
        );
    }
}
