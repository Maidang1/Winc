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

fn attach_agent_tab(app: &mut App, address: &str, tab_id: u16) -> winc_editor::DocumentId {
    let idx = app.editor.new_terminal(address);
    let doc_id = app.editor.documents[idx].id;
    let mut tab = crate::app::terminal::TermTab::new(
        tab_id,
        winc_pty::protocol::Size {
            cols: 80,
            rows: 24,
            width: 0,
            height: 0,
        },
    );
    tab.agent = Some(address.into());
    let mut group = crate::app::terminal::groups::TermGroup::empty(1.0);
    group.editor = Some(doc_id);
    group.shown = true;
    app.terminal.groups.push(group);
    app.terminal.groups.last_mut().unwrap().tabs.push(tab);
    doc_id
}

fn setup_active_dispatch_app() -> App {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    app.layout.editor = Rect::new(260.0, 40.0, 960.0, 740.0);

    let doc_id = attach_agent_tab(&mut app, "t66", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);

    let terms = vec![
        mk_term("t66", None, "/repo", "working", 100, true),
        mk_term("t67", Some("t66"), "/repo", "done", 200, true),
    ];
    app.agents_hub().borrow_mut().replace_for_test(terms, 1);
    app.agents_hub()
        .borrow_mut()
        .set_state_for_test(ConnectionState::Ready);
    app
}

fn hit_center(app: &App, pred: impl Fn(&AgentTarget) -> bool) -> (f32, f32) {
    let (rect, _) = app
        .hits
        .agents
        .iter()
        .find(|(_, t)| pred(t))
        .expect("expected agent hit rect");
    (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0)
}

#[test]
fn dispatch_tree_panel_hit_testing_scroll_and_hop_click() {
    use winit::event::MouseButton;

    // 场景一：目标 agent 尚未打开标签，点击派发树节点应关闭旧标签并排队 attach 新目标。
    let mut app = setup_active_dispatch_app();
    paint(&mut app);

    let area = app.editor_terminal_area();
    let (tx, ty) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    assert!(app.terminal_contains(tx, ty));
    assert_eq!(app.target_at(tx, ty), crate::app::input::mouse::Target::Terminal);

    let (hx, hy) = hit_center(&app, |t| matches!(t, AgentTarget::HopNode(a) if a == "t67"));
    assert!(
        !app.terminal_contains(hx, hy),
        "dispatch tree node must not be swallowed by terminal_contains"
    );
    let hop_target = app.target_at(hx, hy);
    match hop_target {
        crate::app::input::mouse::Target::Agent(idx) => {
            assert_eq!(
                app.hits.agents[idx].1,
                AgentTarget::HopNode("t67".into())
            );
        }
        other => panic!("expected Target::Agent(HopNode(t67)), got {other:?}"),
    }
    assert_eq!(
        app.scroll_target_at(hx, hy),
        crate::app::scroll::ScrollTarget::AgentsTreePanel
    );

    let (cx, cy) = hit_center(&app, |t| matches!(t, AgentTarget::PanelClose));
    assert!(!app.terminal_contains(cx, cy));
    match app.target_at(cx, cy) {
        crate::app::input::mouse::Target::Agent(idx) => {
            assert_eq!(app.hits.agents[idx].1, AgentTarget::PanelClose);
        }
        other => panic!("expected Target::Agent(PanelClose), got {other:?}"),
    }

    let (dx, dy) = hit_center(&app, |t| matches!(t, AgentTarget::PanelDivider));
    assert!(!app.terminal_contains(dx, dy));
    assert_eq!(
        app.target_at(dx, dy),
        crate::app::input::mouse::Target::AgentPanelDivider
    );

    // 模拟真实鼠标移动、按下、松开点击 t67。
    app.on_mouse_move(hx, hy);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_up(MouseButton::Left);
    assert!(
        app.terminal
            .want_attach
            .iter()
            .any(|a| a.as_deref() == Some("t67")),
        "clicking HopNode(t67) must queue hc attach for t67"
    );
    assert!(
        app.find_agent_document("t66").is_none(),
        "hop_agent should close the previous t66 tab"
    );

    // 场景二：目标 agent 已有打开的标签，点击派发树节点应直接切到该标签。
    let mut app = setup_active_dispatch_app();
    attach_agent_tab(&mut app, "t67", 2);
    paint(&mut app);

    let (hx, hy) = hit_center(&app, |t| matches!(t, AgentTarget::HopNode(a) if a == "t67"));
    app.on_mouse_move(hx, hy);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_up(MouseButton::Left);
    assert_eq!(app.active_agent_address().as_deref(), Some("t67"));
}

#[test]
fn agent_editor_terminal_size_matches_active_tab_area() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    app.layout.editor = Rect::new(260.0, 40.0, 960.0, 740.0);
    app.agents.panel_open = true;

    let terms = vec![mk_term("t66", None, "/repo", "working", 100, true)];
    app.agents_hub().borrow_mut().replace_for_test(terms, 1);
    app.agents_hub()
        .borrow_mut()
        .set_state_for_test(ConnectionState::Ready);

    // 仍在看板标签页上时计算打开 t66 的预期网格大小。
    app.show_agents_board();
    let predicted = app.agent_editor_terminal_size("t66");

    // 真正激活 t66 终端标签页后的实际网格大小应完全一致（避免二次 SIGWINCH Resize）。
    let doc_id = attach_agent_tab(&mut app, "t66", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);
    assert!(app.agents_dispatch_panel_visible());
    let actual = app.editor_terminal_size();
    assert_eq!(predicted, actual);
}

#[test]
fn agent_views_hide_status_bar_breadcrumbs() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    app.show_agents_board();
    assert!(app.crumbs().is_empty(), "agent board must hide status crumb");

    let doc_id = attach_agent_tab(&mut app, "t66", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);
    assert!(
        app.crumbs().is_empty(),
        "agent terminal must hide status crumb"
    );

    app.agents.overview = true;
    assert!(app.crumbs().is_empty(), "overview must hide status crumb");
}

#[test]
fn hc_remote_machines_render_in_rail_overview_and_picker() {
    use winc_agent::{Machine, MachineState};

    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root_dir = sample_folder(if dark {
            "agents-hc-dark"
        } else {
            "agents-hc-light"
        });
        app.open_folder_now(&root_dir);
        app.agents_hub().borrow_mut().set_machines_for_test(vec![
            Machine {
                name: "cage".into(),
                target: "ssh cage".into(),
                host: "lima-cage".into(),
                id: "m1".into(),
                state: MachineState::Connected,
                version: "0.1.23".into(),
                via: true,
                temporary: false,
                session: None,
                why: None,
                since_ms: None,
            },
            Machine {
                name: "10.36.30.35".into(),
                target: "liuwei@10.36.30.35".into(),
                host: "n36-030-035".into(),
                id: "m2".into(),
                state: MachineState::NeedsLogin,
                version: "0.1.23".into(),
                via: false,
                temporary: false,
                session: None,
                why: Some("password required".into()),
                since_ms: None,
            },
        ]);
        app.agents_hub().borrow_mut().replace_for_test(
            vec![
                mk_term("t1", None, root_dir.to_str().unwrap(), "working", 100, true),
                mk_term("cage/t9", None, "/home/cage", "working", 200, true),
            ],
            1,
        );
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);

        // 总览中应同时出现本机泳道、远端机器入口与「+ HC 主机」按钮。
        app.agents.overview = true;
        paint(&mut app);
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::HcMachines)));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::HcMachineAdd)));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::Machine(n) if n == "cage")));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::MachineLogin(n) if n == "10.36.30.35")));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { root: None, address } if address == "cage/t9")));

        // 打开 HC 远程主机面板并绘制（避免测试启动真实 hc 进程）。
        app.agents.connected = true;
        app.open_hc_machines_picker();
        paint(&mut app);
        app.close_picker();

        // 验证 3 输入框 + 复选框的添加远端主机对话框在明暗主题下均能正常绘制。
        app.open_hc_machine_add_dialog(Some("u@vps".into()));
        paint(&mut app);
        app.close_form_dialog();

        // 添加并激活 HC 远端工作区：验证左栏、远端看板与总览泳道。
        let hc_ws = winc_config::HcWorkspace {
            machine: "cage".into(),
            path: "/home/cage".into(),
        };
        app.activate_hc_workspace(hc_ws.clone());
        paint(&mut app);
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::HcWorkspace(w) if w == &hc_ws)));
        app.agents.overview = true;
        paint(&mut app);
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::HcWorkspace(w) if w == &hc_ws)));
        let _ = std::fs::remove_dir_all(&root_dir);
    }
}
