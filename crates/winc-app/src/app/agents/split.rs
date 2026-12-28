//! 侧栏和会话菜单共用原生窗格。地址只对应一个终端，重新组合时移动原标签。

use cpui_render::Rect;
use winc_editor::panes::Axis;

use super::AgentTarget;
use crate::app::App;
use crate::app::workspace::panes::TabDrop;

impl App {
    /// 不能把同一个聊天拆成两份。其他窗格的会话可直接聚焦。
    pub(crate) fn can_split_agent(&self, address: &str) -> bool {
        self.agents_enabled()
            && self.chat_supported(address)
            && self.editor.active().is_some()
            && self.active_agent_address().as_deref() != Some(address)
    }

    /// 从菜单在前台窗格右侧打开聊天，已有窗格则直接切过去。
    pub(crate) fn split_agent(&mut self, address: &str) {
        if !self.can_split_agent(address) {
            return;
        }
        let drop = TabDrop::Split {
            pane: self.editor.panes.focused,
            axis: Axis::Row,
            before: false,
        };
        self.open_split_chat(address, drop, false);
    }

    fn open_split_chat(&mut self, address: &str, drop: TabDrop, moving: bool) {
        // 窗格独立切换终端/聊天，后续修改全局默认值不改变旁边会话的显示方式。
        self.agents.chat.modes.insert(address.to_owned(), true);
        self.open_agent_in(address, Some(drop), moving);
    }

    /// 同一会话并排打开终端与对话（共用同一 PTY）。若已有该会话的终端窗格，直接聚焦，不重复拆分。
    pub(crate) fn open_chat_terminal_beside(&mut self, address: &str) {
        if !self.agents_enabled() || !self.chat_supported(address) {
            return;
        }
        let Some(doc_id) = self.find_agent_document(address) else {
            return;
        };
        if self.editor.is_detached(doc_id) {
            return;
        }
        // 已存在同一会话的终端窗格时直接聚焦，避免重复拆分或新建 PTY。
        let focused = self.editor.panes.focused;
        if self.editor.tabs().iter().any(|d| d.id == doc_id)
            && self.chat_address_in(doc_id, focused).is_none()
        {
            if let Some(index) = self.editor.index_of(doc_id) {
                self.activate_tab(index);
            }
            self.activate_editor_terminal();
            self.settle_focus();
            self.request_redraw();
            return;
        }
        if let Some(term_pane) = self
            .editor
            .panes
            .others
            .iter()
            .find(|p| p.tabs.contains(&doc_id) && self.chat_address_in(doc_id, p.id).is_none())
            .map(|p| p.id)
        {
            self.focus_pane(term_pane);
            if let Some(index) = self.editor.index_of(doc_id) {
                self.activate_tab(index);
            }
            self.activate_editor_terminal();
            self.settle_focus();
            self.request_redraw();
            return;
        }
        // 先聚焦会话所在窗格，将其固定为对话视图，再向右拆分出同一文档的终端窗格。
        self.focus_editor_terminal_document(doc_id);
        let chat_pane = self.editor.panes.focused;
        self.agents.chat.pane_modes.insert((chat_pane, doc_id), true);
        self.split_editor(Axis::Row);
        let term_pane = self.editor.panes.focused;
        if term_pane == chat_pane {
            return;
        }
        self.agents.chat.pane_modes.insert((term_pane, doc_id), false);
        if let Some(index) = self.editor.index_of(doc_id) {
            self.activate_tab(index);
        }
        self.activate_editor_terminal();
        self.settle_focus();
        self.relayout();
        self.sync_terminal();
        self.request_redraw();
    }

    /// 从侧栏拖入中部默认并排；四条边沿用文件标签的方向和预览。
    fn agent_drop_at(&self, address: &str, pos: (f32, f32)) -> Option<(TabDrop, Rect)> {
        if self.overlay_covers(pos.0, pos.1) || self.panel_covers(pos.0, pos.1) {
            return None;
        }
        let (pane, edge) = self.pane_drop_at(pos)?;
        let (tabs, active) = self.editor.pane_tabs(pane.id);
        let id = self.find_agent_document(address);
        if active.is_none() || (tabs.len() == 1 && active == id) {
            return None;
        }
        let (axis, before) = edge.unwrap_or((Axis::Row, false));
        let area = self.drop_area(pane.id, Some((axis, before)))?;
        Some((
            TabDrop::Split {
                pane: pane.id,
                axis,
                before,
            },
            area,
        ))
    }

    /// 越过单击容差后取走按下目标，取消或拖回原处均不会误触单击。
    pub(in crate::app) fn drag_sidebar_agent(&mut self, x: f32, y: f32) -> bool {
        if self.agents.dragged_agent.is_none() {
            let Some((AgentTarget::OpenAgent { root, address }, start)) = &self.agents.pressed
            else {
                return false;
            };
            if (x - start.0).hypot(y - start.1) <= 8.0 || !self.chat_supported(address) {
                return false;
            }
            if let Some(root) = root
                && self.editor.root().is_none_or(|here| {
                    super::ownership::canonical(here) != super::ownership::canonical(root)
                })
            {
                return false;
            }
            self.agents.dragged_agent = Some(address.clone());
            self.agents.pressed = None;
        }
        self.panes.drop = self
            .agents
            .dragged_agent
            .as_deref()
            .and_then(|address| self.agent_drop_at(address, (x, y)));
        self.request_redraw();
        true
    }

    pub(in crate::app) fn release_sidebar_agent(&mut self, left: bool) -> bool {
        let Some(address) = self.agents.dragged_agent.take() else {
            return false;
        };
        self.panes.drop = None;
        if left
            && self.agents_enabled()
            && self.chat_supported(&address)
            && let Some((drop, _)) = self.agent_drop_at(&address, self.pointer.mouse)
        {
            self.open_split_chat(&address, drop, true);
        }
        self.refresh_pointer_hover();
        self.request_redraw();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Focus;
    use crate::app::agents::tests::sample_terminal;
    use crate::app::snapshot::{blank_app, click, paint};
    use crate::app::terminal::TermTab;
    use crate::app::workspace::file_drop::DropZone;
    use winit::event::MouseButton;

    fn setup() -> App {
        let mut app = blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        let terms = ["t1", "t2", "t3"].map(|addr| sample_terminal(addr, None, 100));
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(terms.into(), 1);
        app.attach_agent_tab_for_test("t1");
        app.relayout();
        app
    }

    // 模拟 helper 返回一个新建的终端，走真实的终端放置流程。
    fn attach(app: &mut App, id: u16, drop: TabDrop) {
        let at = app.ensure_terminal_panel_group();
        let mut tab = TermTab::new(id, app.terminal_size());
        tab.agent = Some(format!("t{id}"));
        app.with_terminal_group(at, |app| app.terminal.tabs.push(tab));
        app.move_terminal_tab_to_editor(id, drop);
    }

    #[test]
    fn split_preserves_source_and_routes_clicks_and_attachments() {
        let mut app = setup();
        let left = app.editor.panes.focused;
        let first = app.editor.active().unwrap().id;
        app.editor.new_untitled();
        app.focus_editor_terminal_document(first);
        assert!(!app.can_split_agent("t1"));
        app.split_agent("t2");
        app.split_agent("t2");
        assert_eq!(app.terminal.want_attach, [Some("t2".into())]);
        attach(
            &mut app,
            2,
            TabDrop::Split {
                pane: left,
                axis: Axis::Row,
                before: false,
            },
        );
        assert_eq!(app.editor.pane_tabs(left).1, Some(first));
        assert_eq!(app.shown_chat().unwrap().1, "t2");
        paint(&mut app);
        let field = app.agents.chat.views["t1"].field.view.area;
        let at = (field.x + 4., field.y + 4.);
        assert_eq!(app.drop_zone(at.0, at.1), DropZone::AgentChat("t1".into()));
        assert_eq!(app.shown_chat().unwrap().1, "t2");
        click(&mut app, at);
        assert_eq!(app.editor.panes.focused, left);
        assert_eq!(app.focus, Focus::AgentChat);
        app.focused_field().unwrap().insert("only left");
        app.open_agent("t2");
        assert_eq!(app.agents.chat.views["t1"].field.text(), "only left");
        assert_eq!(app.focused_field().unwrap().text(), "");
        app.choose_agent_view("t2", false);
        assert!(app.shown_chat().is_none());
        assert_eq!(app.chat_at(at.0, at.1).unwrap().1, "t1");
    }

    #[test]
    fn nested_chat_does_not_collapse_the_code_pane() {
        let mut app = setup();
        let first = app.editor.active().unwrap().id;
        let file = app.editor.new_untitled();
        let file = app.editor.documents[file].id;
        app.focus_editor_terminal_document(first);
        app.toggle_session_split();
        assert!(app.session_split_active());
        let left = app.editor.panes.focused;
        app.agents.current_address = Some("t2".into());
        attach(
            &mut app,
            2,
            TabDrop::Split {
                pane: left,
                axis: Axis::Column,
                before: false,
            },
        );
        assert!(!app.session_split_active());
        app.toggle_session_split();
        assert_eq!(app.editor.panes.tree.panes().len(), 3);
        assert!(app.leave_session_tab());
        assert!(app.session_split_active());
        assert!(app.editor.document(file).is_some());
    }

    #[cfg(unix)]
    #[test]
    fn moving_a_live_tab_to_another_edge_keeps_one_connection_per_chat() {
        use winc_pty::protocol::ToHelper;

        let mut app = setup();
        let dir = tempfile::tempdir().unwrap();
        let log = app.attach_recording_helper(dir.path());
        let left = app.editor.panes.focused;
        app.split_agent("t2");
        let second = app.find_agent_document("t2").unwrap();
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        paint(&mut app);
        let tab = app.hits.tabs.iter().find(|h| h.index == 0).unwrap().tab;
        let target = app
            .panes
            .rects
            .iter()
            .find(|r| r.id == left)
            .unwrap()
            .editor;
        app.press_tab(0, (tab.x + 10., tab.y + 5.));
        app.on_mouse_move(target.x + target.w / 2., target.y + 6.);
        assert!(matches!(
            app.panes.drop,
            Some((
                TabDrop::Split {
                    axis: Axis::Column,
                    before: true,
                    ..
                },
                _
            ))
        ));
        app.on_mouse_up(MouseButton::Left);
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        assert_eq!(app.editor.active().unwrap().id, second);
        app.open_agent("t1");
        app.split_agent("t2");
        assert_eq!(app.editor.active().unwrap().id, second);
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        let sent = app.sent_to_helper(&log);
        assert_eq!(
            sent.iter()
                .filter(|m| matches!(m, ToHelper::Spawn { .. }))
                .count(),
            1
        );
        assert!(!sent.iter().any(|m| matches!(m, ToHelper::Close { .. })));
    }

    #[test]
    fn sidebar_drop_revives_parked_chat_and_replaces_only_one_pane() {
        let mut app = setup();
        let source = app.editor.panes.focused;
        let first = app.editor.active().unwrap().id;
        app.agents.current_address = Some("t2".into());
        attach(
            &mut app,
            2,
            TabDrop::Into {
                pane: source,
                at: Some(0),
            },
        );
        assert!(app.editor.is_detached(first));
        app.agents.pressed = Some((
            AgentTarget::OpenAgent {
                root: None,
                address: "t1".into(),
            },
            (20., 40.),
        ));
        let area = app.layout.editor;
        app.on_mouse_move(area.x + area.w / 2., area.bottom() - 8.);
        assert!(matches!(
            app.panes.drop,
            Some((
                TabDrop::Split {
                    axis: Axis::Column,
                    before: false,
                    ..
                },
                _
            ))
        ));
        app.on_mouse_up(MouseButton::Left);
        assert_eq!(app.editor.active().unwrap().id, first);
        assert!(app.agents.parked.is_empty());
        let bottom = app.editor.panes.focused;
        assert_ne!(source, bottom);
        let second = app.find_agent_document("t2").unwrap();
        app.agents.current_address = Some("t3".into());
        attach(
            &mut app,
            3,
            TabDrop::Into {
                pane: bottom,
                at: Some(0),
            },
        );
        assert_eq!(app.editor.pane_tabs(source).1, Some(second));
        assert!(app.editor.is_detached(first));
        app.open_agent("t1");
        assert_eq!(app.editor.panes.focused, bottom);
        assert_eq!(app.editor.pane_tabs(source).1, Some(second));
        assert!(app.leave_session_tab());
        assert_eq!(app.editor.panes.focused, source);
        assert_eq!(app.shown_chat().unwrap().1, "t2");
        assert!(!app.editor.panes.is_split());
    }

    #[test]
    fn chat_open_terminal_shares_one_pty_handles_focus_resize_reopen_and_close_either_side() {
        let mut app = setup();
        let doc_id = app.find_agent_document("t1").unwrap();
        let group_count = app.terminal.group_count();
        let chat_pane = app.editor.panes.focused;
        assert_eq!(app.shown_chat().unwrap().1, "t1");

        // 1. ChatOpenTerminal opens terminal beside chat using the exact same document & PTY.
        app.run_chat_menu_command("t1", crate::app::input::context_menu::MenuCommand::ChatOpenTerminal);
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        assert_eq!(app.terminal.group_count(), group_count);
        assert!(app.terminal.want_attach.is_empty());
        let term_pane = app.editor.panes.focused;
        assert_ne!(term_pane, chat_pane);
        assert!(app.chat_address_in(doc_id, chat_pane).is_some());
        assert!(app.chat_address_in(doc_id, term_pane).is_none());
        assert_eq!(app.focus, Focus::Terminal);

        // 2. Repeated ChatOpenTerminal focuses existing terminal pane without creating a 3rd pane.
        app.focus_pane(chat_pane);
        assert_eq!(app.focus, Focus::AgentChat);
        app.open_chat_terminal_beside("t1");
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        assert_eq!(app.editor.panes.focused, term_pane);
        assert_eq!(app.focus, Focus::Terminal);

        // 3. Paint, verify hit-testing, focus, and input routing on both sides.
        paint(&mut app);
        let chat_rect = app.panes.rects.iter().find(|r| r.id == chat_pane).unwrap().editor;
        let term_rect = app.panes.rects.iter().find(|r| r.id == term_pane).unwrap().editor;
        let chat_pt = (chat_rect.x + 12., chat_rect.y + 12.);
        let term_pt = (term_rect.x + 12., term_rect.y + 12.);
        assert_eq!(app.chat_at(chat_pt.0, chat_pt.1).unwrap().1, "t1");
        assert!(app.chat_at(term_pt.0, term_pt.1).is_none());
        assert!(app.terminal_group_at(chat_pt.0, chat_pt.1).is_none());
        assert!(app.terminal_group_at(term_pt.0, term_pt.1).is_some());

        // Clicking chat side routes keyboard input to chat composer.
        click(&mut app, chat_pt);
        assert_eq!(app.editor.panes.focused, chat_pane);
        assert_eq!(app.focus, Focus::AgentChat);
        app.focused_field().unwrap().insert("hello beside");
        assert_eq!(app.agents.chat.views["t1"].field.text(), "hello beside");

        // 4. Resizing the divider updates editor_terminal_card to the terminal pane's width.
        let before_w = app.editor_terminal_card(doc_id).w;
        if let Some(share) = app.editor.panes.tree.share_mut(0) {
            *share = 0.35;
        }
        app.relayout();
        let after_w = app.editor_terminal_card(doc_id).w;
        assert!((after_w - before_w).abs() > 10.0);

        // 5. View switching via toggle_agent_chat works on the first call from the terminal side,
        //    and does not leak to another session opened in the same pane.
        app.focus_pane(term_pane);
        assert!(app.chat_address_in(doc_id, term_pane).is_none());
        app.toggle_agent_chat();
        assert!(app.chat_address_in(doc_id, term_pane).is_some());
        app.toggle_agent_chat();
        assert!(app.chat_address_in(doc_id, term_pane).is_none());

        // Another session in term_pane must not inherit t1's terminal override.
        app.state.agents.prefer_terminal = false;
        app.agents.chat.modes.insert("t2".into(), true);
        let doc2 = app.editor.new_terminal("t2");
        let doc2 = app.editor.documents[doc2].id;
        let at = app.ensure_terminal_panel_group();
        let mut tab = TermTab::new(2, app.terminal_size());
        tab.agent = Some("t2".into());
        app.with_terminal_group(at, |app| app.terminal.tabs.push(tab));
        app.terminal.groups[at].editor = Some(doc2);
        assert!(app.chat_address_in(doc2, term_pane).is_some());
        app.close_editor_terminal_session(doc2);
        app.detach_terminal_editor_document(doc2);
        app.focus_pane(term_pane);
        if let Some(idx) = app.editor.index_of(doc_id) {
            app.activate_tab(idx);
        }

        // 6. Closing the terminal side keeps the chat side and the same PTY alive.
        app.focus_pane(term_pane);
        assert!(app.leave_session_tab());
        assert!(!app.editor.panes.is_split());
        assert_eq!(app.find_agent_document("t1"), Some(doc_id));
        assert_eq!(app.terminal.group_count(), group_count);
        assert_eq!(app.shown_chat().unwrap().1, "t1");
        assert_eq!(app.focus, Focus::AgentChat);

        // 7. Re-open beside, then close the chat side: terminal side and PTY survive.
        app.open_chat_terminal_beside("t1");
        assert_eq!(app.editor.panes.tree.panes().len(), 2);
        let new_term_pane = app.editor.panes.focused;
        let new_chat_pane = app.editor.panes.others[0].id;
        app.focus_pane(new_chat_pane);
        assert!(app.leave_session_tab());
        assert!(!app.editor.panes.is_split());
        assert_eq!(app.editor.panes.focused, new_term_pane);
        assert_eq!(app.find_agent_document("t1"), Some(doc_id));
        assert_eq!(app.terminal.group_count(), group_count);
        assert!(app.shown_chat().is_none());
        assert_eq!(app.focus, Focus::Terminal);

        // 8. Closing the session completely cleans up pane_modes and document.
        app.close_editor_terminal_session(doc_id);
        app.detach_terminal_editor_document(doc_id);
        assert!(app.find_agent_document("t1").is_none());
        assert!(app.agents.chat.pane_modes.is_empty());
    }

    #[test]
    fn dual_terminal_same_pty_routes_both_sides_and_switching_right_keeps_left_session() {
        let mut app = setup();
        let doc1 = app.find_agent_document("t1").unwrap();
        let left = app.editor.panes.focused;

        // Open terminal beside chat for t1, then switch left side to terminal too (dual-terminal same PTY).
        app.open_chat_terminal_beside("t1");
        let right = app.editor.panes.focused;
        assert_ne!(left, right);
        if let Some(share) = app.editor.panes.tree.share_mut(0) {
            *share = 0.35;
        }
        app.focus_pane(left);
        app.toggle_agent_chat();
        assert!(app.chat_address_in(doc1, left).is_none());
        assert!(app.chat_address_in(doc1, right).is_none());

        paint(&mut app);
        let left_rect = app.panes.rects.iter().find(|r| r.id == left).unwrap().editor;
        let right_rect = app.panes.rects.iter().find(|r| r.id == right).unwrap().editor;
        let left_pt = (left_rect.x + 12., left_rect.y + 12.);
        let right_pt = (right_rect.x + 12., right_rect.y + 12.);

        // Both sides hit-test as terminal, sizing follows the focused terminal pane, and
        // incremental terminal_change covers both non-equal-width panes without dropping either.
        assert!(app.terminal_group_at(left_pt.0, left_pt.1).is_some());
        assert!(app.terminal_group_at(right_pt.0, right_pt.1).is_some());
        assert!((app.editor_terminal_card(doc1).w - left_rect.w).abs() < 1.0);
        let tab_id = app.terminal.tab().unwrap().id;
        let (_, both_damage) = app.terminal_change(tab_id, &[0], true).unwrap();
        assert!(both_damage.x <= left_rect.x + 1.0);
        assert!(both_damage.right() >= right_rect.right() - 1.0);
        assert!(both_damage.h < left_rect.h);

        click(&mut app, right_pt);
        assert_eq!(app.editor.panes.focused, right);
        assert_eq!(app.focus, Focus::Terminal);
        assert!((app.editor_terminal_card(doc1).w - right_rect.w).abs() < 1.0);

        click(&mut app, left_pt);
        assert_eq!(app.editor.panes.focused, left);
        assert_eq!(app.focus, Focus::Terminal);
        assert!((app.editor_terminal_card(doc1).w - left_rect.w).abs() < 1.0);

        // Switch left back to chat: single-side terminal damage shrinks back to right pane only.
        app.toggle_agent_chat();
        assert!(app.chat_address_in(doc1, left).is_some());
        paint(&mut app);
        let (_, right_only_damage) = app.terminal_change(tab_id, &[0], true).unwrap();
        assert!(right_only_damage.x >= right_rect.x - 1.0);
        assert!(right_only_damage.right() <= right_rect.right() + 1.0);

        app.focus_pane(right);
        app.agents.current_address = Some("t2".into());
        attach(
            &mut app,
            2,
            TabDrop::Into {
                pane: right,
                at: Some(0),
            },
        );
        let doc2 = app.find_agent_document("t2").unwrap();
        // Left pane must still hold live session t1 (not detached/parked globally).
        assert!(!app.editor.is_detached(doc1));
        assert_eq!(app.editor.pane_tabs(left).1, Some(doc1));
        assert_eq!(app.editor.pane_tabs(right).1, Some(doc2));
        assert!(app.chat_address_in(doc1, left).is_some());
        assert!(app.chat_address_in(doc2, right).is_some());
        assert!(!app.agents.chat.pane_modes.contains_key(&(right, doc1)));

        // Close right session t2, then switch back to t1 cleanly.
        assert!(app.leave_session_tab());
        assert!(!app.editor.panes.is_split());
        assert_eq!(app.editor.panes.focused, left);
        assert_eq!(app.shown_chat().unwrap().1, "t1");
        assert_eq!(app.focus, Focus::AgentChat);
        // After closing split and switching back to terminal, damage is strictly single-pane.
        app.toggle_agent_chat();
        paint(&mut app);
        let (_, single_damage) = app.terminal_change(tab_id, &[0], true).unwrap();
        assert!((single_damage.w - app.layout.editor.w).abs() <= 1.0);
        assert!(single_damage.h < app.layout.editor.h);
    }
}
