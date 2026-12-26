//! 在已加载的聊天正文中查找。使用排版后的纯文本字节位置，避免 Markdown 标记导致错位。
use super::{App, Arc, ChatItem, ChatView, Key, NamedKey, Range, TextField};
use std::ops::ControlFlow;
use winc_search::{Matcher, Options};

#[derive(Default)]
pub(crate) struct Find {
    pub(crate) field: TextField,
    pub(crate) hits: Vec<(usize, Range<usize>)>,
    pub(crate) index: usize,
    pub(crate) dirty: bool,
    from_bottom: bool,
}

impl ChatView {
    pub(crate) fn update_find(&mut self) {
        let Some(mut find) = self.find.take() else {
            return;
        };
        let prev = find.hits.get(find.index).cloned();
        find.hits.clear();
        let q = find.field.text().trim();
        if !q.is_empty()
            && let Ok(matcher) = Matcher::new(
                q,
                Options {
                    case_sensitive: false,
                    whole_word: false,
                    regex: false,
                },
            )
        {
            for row in &self.rows {
                if !matches!(
                    row.item.as_ref(),
                    ChatItem::User(_) | ChatItem::Assistant(_)
                ) {
                    continue;
                }
                let key = Arc::as_ptr(&row.item) as usize;
                let Some(layout) = self.layout_for_row(key, true) else {
                    continue;
                };
                if matcher
                    .find_all(layout.plain_text(), |start, end| {
                        find.hits.push((key, start..end));
                        if find.hits.len() >= 100_000 {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    })
                    .is_break()
                {
                    break;
                }
            }
        }
        let keep = prev.and_then(|old| find.hits.iter().position(|h| h == &old));
        find.index = keep.unwrap_or_else(|| {
            if find.from_bottom {
                find.hits.len().saturating_sub(1)
            } else {
                0
            }
        });
        find.dirty = false;
        self.find = Some(find);
        if keep.is_none() {
            self.reveal_match();
        }
    }

    pub(super) fn dirty_find(&mut self) {
        if let Some(find) = &mut self.find {
            find.dirty = true;
        }
    }

    fn reveal_match(&mut self) {
        let Some((key, range)) = self
            .find
            .as_ref()
            .and_then(|f| f.hits.get(f.index))
            .cloned()
        else {
            return;
        };
        let Some(index) = self
            .rows
            .iter()
            .position(|row| Arc::as_ptr(&row.item) as usize == key)
        else {
            return;
        };
        self.reveal_row(index);
        if matches!(self.rows[index].item.as_ref(), ChatItem::User(_)) {
            self.open.insert(key);
        }
        let y = self
            .layout_for_row(key, true)
            .and_then(|l| l.range_top(range))
            .unwrap_or(0.);
        self.pending_jump = Some((key, y));
        self.stick = false;
    }

    fn find_step(&mut self, previous: bool) {
        let Some(find) = &mut self.find else { return };
        let n = find.hits.len();
        if n > 0 {
            find.index = (find.index + if previous { n - 1 } else { 1 }) % n;
            self.reveal_match();
        }
    }

    fn jump_turn(&mut self, previous: bool) {
        let offset = self.scroll;
        let mut turns = self.rows.iter().filter_map(|row| {
            if !matches!(row.item.as_ref(), ChatItem::User(_)) {
                return None;
            }
            self.row_tops
                .get(&(Arc::as_ptr(&row.item) as usize))
                .map(|(y, _)| (y - 13.).max(0.))
        });
        let target = if previous {
            turns.rfind(|&y| y < offset - 4.).unwrap_or(0.)
        } else {
            turns
                .find(|&y| y > offset + 4.)
                .unwrap_or(self.max_scroll())
        };
        self.scroll_to(target);
    }
}

impl App {
    pub(in crate::app) fn find_in_chat(&mut self, step: Option<bool>) {
        if self.agents.chat.rewind_dialog.is_some() {
            return;
        }
        let Some(v) = self.shown_chat_view_mut() else {
            return;
        };
        if v.permissions.dialog.is_some() {
            return;
        }
        v.popup.close();
        v.picker = None;
        if let Some(previous) = step
            && v.find.is_some()
        {
            v.find_step(previous);
        } else {
            let selected = v.selected_message_text();
            v.selection = None;
            let f = v.find.get_or_insert_with(|| Find {
                from_bottom: v.stick,
                ..Find::default()
            });
            if let Some(text) = selected
                && !text.contains('\n')
            {
                f.field.set_text(&text);
                f.hits.clear();
            }
            f.field.select_all();
            v.update_find();
        }
        self.reset_blink();
        self.request_redraw();
    }

    pub(in crate::app) fn chat_navigation(&mut self, key: &Key, base: &str, cmd: bool) -> bool {
        if self.agents.chat.rewind_dialog.is_some() || !self.ime.field_preedit.is_empty() {
            return false;
        }
        let mods = self.pointer.modifiers;
        let Some(v) = self.shown_chat_view_mut() else {
            return false;
        };
        if v.permissions.dialog.is_some() {
            return false;
        }
        if cmd && !mods.shift_key() && !mods.alt_key() && base.eq_ignore_ascii_case("f") {
            self.find_in_chat(None);
        } else if cmd
            && mods.alt_key()
            && matches!(key, Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp))
            && v.picker.is_none()
        {
            v.jump_turn(*key == NamedKey::ArrowUp);
        } else if mods.control_key() && v.popup.is_open() && (base == "n" || base == "p") {
            v.popup.move_selection(base == "n");
        } else {
            return false;
        }
        self.request_redraw();
        true
    }
}
