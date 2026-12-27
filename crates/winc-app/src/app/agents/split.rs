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
}
