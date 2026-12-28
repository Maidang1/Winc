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
    query: String,
    // 固定住 Arc 身份，避免替换多次后内存地址复用。记录每行结束时的命中数。
    scanned: Vec<(Arc<ChatItem>, usize)>,
}

impl ChatView {
    pub(crate) fn update_find(&mut self) {
        let Some(mut find) = self.find.take() else {
            return;
        };
        let prev = find.hits.get(find.index).cloned();
        let query = find.field.text().trim().to_owned();
        find.scan(
            &query,
            self.rows.iter().filter_map(|row| {
                if !matches!(
                    row.item.as_ref(),
                    ChatItem::User(_) | ChatItem::Assistant(_)
                ) {
                    return None;
                }
                let key = Arc::as_ptr(&row.item) as usize;
                Some((&row.item, self.layout_for_row(key, true)?.plain_text()))
            }),
        );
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
                f.scanned.clear();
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

impl Find {
    fn scan<'a>(&mut self, q: &str, rows: impl Iterator<Item = (&'a Arc<ChatItem>, &'a str)>) {
        if self.query != q || q.is_empty() {
            self.query.clear();
            self.query.push_str(q);
            self.scanned.clear();
            self.hits.clear();
        }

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
            let mut count = 0;
            let mut retained = 0;
            for (item, plain) in rows {
                if let Some((old, end)) = self.scanned.get(count)
                    && Arc::ptr_eq(old, item)
                {
                    retained = *end;
                    count += 1;
                    continue;
                }
                self.scanned.truncate(count);
                self.hits.truncate(retained);
                if retained >= 100_000 {
                    break;
                }
                let key = Arc::as_ptr(item) as usize;
                let stop = matcher
                    .find_all(plain, |start, end| {
                        self.hits.push((key, start..end));
                        if self.hits.len() >= 100_000 {
                            ControlFlow::Break(())
                        } else {
                            ControlFlow::Continue(())
                        }
                    })
                    .is_break();
                retained = self.hits.len();
                self.scanned.push((item.clone(), retained));
                count += 1;
                if stop {
                    break;
                }
            }
            self.scanned.truncate(count);
            self.hits.truncate(retained);
        }
    }
}

#[cfg(test)]
mod measurements {
    use super::*;
    use crate::app::agents::chat::{Row, remote};
    use std::time::Instant;
    use winc_agent::transcript::ToolState;
    fn median(mut measure: impl FnMut()) -> u128 {
        let mut samples = Vec::new();
        for _ in 0..11 {
            let start = Instant::now();
            measure();
            samples.push(start.elapsed().as_micros());
        }
        samples.sort_unstable();
        samples[5]
    }
    #[test]
    #[ignore = "synthetic chat microbenchmark"]
    fn chat_synthetic_medians() {
        let mut view = ChatView::default();
        let make_tools = || {
            (0..3000)
                .map(|i| Row {
                    item: Arc::new(ChatItem::Tool {
                        name: "Bash".into(),
                        detail: format!("echo {i}"),
                        state: ToolState::Done,
                    }),
                    doc: None,
                    meta: winc_agent::transcript::ItemMeta {
                        byte_offset: Some(i),
                        ..Default::default()
                    },
                })
                .collect::<Vec<_>>()
        };
        view.rows = make_tools();
        let next = make_tools();
        let elapsed = median(|| {
            view.open.clear();
            for i in 2800..3000 {
                view.open.insert(view.tool_key(i));
            }
            view.replace_rows(next.clone());
            assert!(view.open.contains(&view.tool_key(2999)));
        });
        eprintln!("3000 tools 200 expanded median {elapsed} us");
        let rows: Vec<_> = (0..3000)
            .map(|i| {
                Arc::new(ChatItem::Assistant(format!(
                    "{} {i} {}",
                    "synthetic text ".repeat(120),
                    if i % 30 == 0 { "needle" } else { "" }
                )))
            })
            .collect();
        let plain = || {
            rows.iter().map(|item| {
                (
                    item,
                    match item.as_ref() {
                        ChatItem::Assistant(s) => s.as_str(),
                        _ => unreachable!(),
                    },
                )
            })
        };
        let mut find = Find::default();
        let elapsed = median(|| {
            find.scan("needle", plain().take(2999));
            find.scan("needle", plain());
            assert_eq!(find.hits.len(), 100);
        });
        eprintln!("3000 rows same search x2 median {elapsed} us");
        let make_remote = || {
            (0..600)
                .map(|i| {
                    Arc::new(ChatItem::Assistant(format!(
                        "**answer {i}**\n\n```rs\nlet a = {i};\n```"
                    )))
                })
                .collect()
        };
        let old = remote::snapshot_rows(make_remote(), &[]);
        let elapsed = median(|| {
            let rows = remote::snapshot_rows(make_remote(), &old);
            assert_eq!(rows.len(), 600);
            std::hint::black_box(rows);
        });
        eprintln!("600 unchanged replies median {elapsed} us");
    }
}

#[cfg(test)]
#[test]
fn updated_search_matches_fresh_after_append_replace_shrink_and_clear() {
    let mut find = Find::default();
    let mut rows = vec![Arc::new(ChatItem::User("你好 Alpha".into()))];
    for (step, q) in ["alpha", "alpha", "alpha", "alpha", "你", "", "alpha"]
        .iter()
        .enumerate()
    {
        match step {
            1 => rows.push(Arc::new(ChatItem::User("alpha Alpha".into()))),
            2 => rows[0] = Arc::new(ChatItem::User("你".into())),
            3 => rows.truncate(1),
            _ => {}
        }
        let plain = || {
            rows.iter().map(|item| {
                (
                    item,
                    match item.as_ref() {
                        ChatItem::User(s) => s.as_str(),
                        _ => unreachable!(),
                    },
                )
            })
        };
        let mut fresh = Find::default();
        fresh.scan(q, plain());
        find.scan(q, plain());
        assert_eq!(fresh.hits, find.hits);
        assert_eq!(find.hits.len(), [1, 3, 2, 0, 1, 0, 0][step]);
    }
}
