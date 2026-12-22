//! Agent 看板、派发树面板、总览与空态的离屏截图测试（明暗两套主题）。

use std::path::PathBuf;

use winc_agent::{ConnectionState, Status, Terminal};
use winc_editor::git::WorktreeDiffSummary;

use super::*;
use crate::app::agents::AgentTarget;

fn mk_term(
    addr: &str,
    parent: Option<&str>,
    cwd: &str,
    state: &str,
    created_ms: u64,
    live: bool,
) -> Terminal {
    Terminal {
        address: addr.into(),
        parent: parent.map(str::to_owned),
        name: Some(addr.into()),
        argv: vec!["claude".into()],
        cwd: PathBuf::from(cwd),
        foreground: None,
        title: format!("{addr} task"),
        reported: true,
        status: Some(Status {
            app: Some("claude".into()),
            state: state.into(),
            kind: None,
            title: Some(format!("Working on {addr}")),
            msg: None,
        }),
        status_ms: Some(created_ms),
        created_ms,
        live,
        exit_code: if live { None } else { Some(0) },
        turn: 1,
    }
}

fn enable_agents(app: &mut App) {
    app.config.terminal_enabled = Some(true);
    app.config.agents_enabled = Some(true);
}

#[test]
fn agents_board_renders_dispatch_forest_light_and_dark() {
    let mut shots = Vec::new();
    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root_dir = sample_folder(if dark { "agents-board-dark" } else { "agents-board-light" });
        app.open_folder_now(&root_dir);
        app.show_agents_board();

        let solo_dir = root_dir.join("solo");
        let _ = std::fs::create_dir_all(&solo_dir);
        let terms = vec![
            mk_term("t1", None, root_dir.to_str().unwrap(), "working", 100, false),
            mk_term("t2", Some("t1"), solo_dir.to_str().unwrap(), "blocked", 200, true),
            mk_term("t3", Some("t1"), root_dir.to_str().unwrap(), "working", 300, true),
        ];
        app.agents_hub().borrow_mut().replace_for_test(terms, 1);
        app.agents_hub().borrow_mut().changes.insert_for_test(
            &solo_dir,
            WorktreeDiffSummary {
                root: crate::app::agents::ownership::canonical(&solo_dir),
                added: 12,
                deleted: 3,
                untracked: 0,
                includes_committed: false,
                base_ref: "HEAD".into(),
                files: Vec::new(),
            },
        );
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);

        paint(&mut app);
        let nodes = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::Node(_)))
            .count();
        let changes = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::Changes(_)))
            .count();
        assert_eq!(nodes, 3, "dark={dark} should render ghost root + 2 children");
        assert_eq!(changes, 1, "dark={dark} should show solo diff badge hit");
        shots.push(app.frame.renderer.as_ref().unwrap().snapshot().unwrap().pixels.clone());
        let _ = std::fs::remove_dir_all(&root_dir);
    }
    assert_ne!(shots[0], shots[1], "light and dark board snapshots must differ");
}

#[test]
fn agents_dispatch_tree_panel_renders_beside_terminal_light_and_dark() {
    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        app.layout.editor = Rect::new(260.0, 40.0, 960.0, 740.0);

        let idx = app.editor.new_terminal("t1");
        let doc_id = app.editor.documents[idx].id;
        app.activate_tab(idx);
        let mut tab = crate::app::terminal::TermTab::new(
            1,
            winc_pty::protocol::Size {
                cols: 80,
                rows: 24,
                width: 0,
                height: 0,
            },
        );
        tab.agent = Some("t1".into());
        let mut group = crate::app::terminal::groups::TermGroup::empty(1.0);
        group.editor = Some(doc_id);
        group.shown = true;
        app.terminal.groups.push(group);
        app.terminal.group_at = 0;
        app.terminal.tabs.push(tab);

        let terms = vec![
            mk_term("t1", None, "/repo", "working", 100, true),
            mk_term("t2", Some("t1"), "/repo", "done", 200, true),
        ];
        app.agents_hub().borrow_mut().replace_for_test(terms, 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);

        paint(&mut app);
        let hops = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::HopNode(_)))
            .count();
        let has_close = app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelClose));
        let has_divider = app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelDivider));
        assert!(hops >= 1, "dark={dark} dispatch panel must render nodes");
        assert!(has_close && has_divider, "dark={dark} panel chrome hits missing");
        assert!(app.agents.panel_area.w > 0.0 && app.agents.panel_area.w < app.layout.editor.w);

        // 回归断言：派发树面板宽度与信息栏高度只能扣减一次，终端网格不得被二次裁剪。
        let area = app.editor_terminal_area();
        let expected_w =
            app.layout.editor.w - app.agents.panel_width - winc_layout::agents::PANEL_DIVIDER_W;
        assert!(
            (area.w - expected_w).abs() < 1.0,
            "dark={dark} area.w={} expected={expected_w}",
            area.w
        );
        assert!(
            (area.y - (app.layout.editor.y + winc_layout::agents::TERM_HEADER_H)).abs() < 1.0,
            "dark={dark} area.y={} expected={}",
            area.y,
            app.layout.editor.y + winc_layout::agents::TERM_HEADER_H
        );
        let grid = app.terminal_grid();
        assert!(
            grid.w > area.w - 40.0,
            "dark={dark} terminal grid clipped: grid.w={} area.w={}",
            grid.w,
            area.w
        );
    }
}

#[test]
fn agents_overview_renders_10_workspaces_and_18_agents_light_and_dark() {
    let mut shots = Vec::new();
    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let mut workspaces = Vec::new();
        let mut terms = Vec::new();
        for i in 0..10 {
            let ws = PathBuf::from(format!("/ws/project-{i}"));
            app.state.remember_workspace(&ws);
            workspaces.push(ws);
        }
        let states = ["blocked", "error", "working", "done"];
        for i in 0..18 {
            let ws = &workspaces[i % 10];
            let addr = format!("t{}", i + 1);
            terms.push(mk_term(
                &addr,
                None,
                ws.to_str().unwrap(),
                states[i % states.len()],
                100 + i as u64,
                true,
            ));
        }
        app.agents_hub().borrow_mut().replace_for_test(terms, 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);
        app.agents.overview = true;
        app.relayout();

        paint(&mut app);
        let rail_hits = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::Workspace(_)))
            .count();
        let open_hits = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::OpenAgent { .. }))
            .count();
        assert!(rail_hits >= 10, "dark={dark} expected >=10 workspace hits, got {rail_hits}");
        assert!(open_hits >= 1, "dark={dark} expected visible agent hits in overview");
        assert_ne!(
            app.target_at(400.0, 200.0),
            crate::app::input::mouse::Target::Blocked
        );
        shots.push(app.frame.renderer.as_ref().unwrap().snapshot().unwrap().pixels.clone());
    }
    assert_ne!(shots[0], shots[1], "light and dark overview snapshots must differ");
}

#[test]
fn agents_empty_states_render_light_and_dark() {
    for dark in [false, true] {
        let root_dir = sample_folder(if dark { "agents-empty-dark" } else { "agents-empty-light" });
        for state in [
            ConnectionState::Missing,
            ConnectionState::Incompatible { version: "0.0.1".into() },
            ConnectionState::Ready,
        ] {
            let mut app = blank_app(dark);
            enable_agents(&mut app);
            app.open_folder_now(&root_dir);
            app.show_agents_board();
            app.agents_hub().borrow_mut().set_state_for_test(state.clone());
            paint(&mut app);
            match state {
                ConnectionState::Missing | ConnectionState::Incompatible { .. } => {
                    assert!(app
                        .hits
                        .agents
                        .iter()
                        .any(|(_, t)| matches!(t, AgentTarget::Recheck)));
                }
                ConnectionState::Ready => {}
                _ => {}
            }
        }

        // 全部看过的空态。
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        app.open_folder_now(&root_dir);
        app.show_agents_board();
        let mut done = mk_term("t9", None, root_dir.to_str().unwrap(), "done", 100, true);
        done.turn = 2;
        app.agents.seen.insert(("t9".into(), 100), 2);
        app.agents_hub().borrow_mut().replace_for_test(vec![done], 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);
        paint(&mut app);
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::ShowSeen)));

        let _ = std::fs::remove_dir_all(&root_dir);
    }
}
