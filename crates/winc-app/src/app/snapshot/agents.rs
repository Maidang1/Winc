//! 侧栏 Agent 列表、紧凑派发树面板、顶栏状态/改动/并排与 HC 远程主机的离屏测试（明暗两套主题）。

use std::path::PathBuf;

use winc_agent::{ConnectionState, Status, Terminal};
use winc_editor::git::WorktreeDiffSummary;
use winc_layout::SidebarView;

use super::*;
use crate::app::agents::{AgentScope, AgentTarget};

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
    app.agents.connected = true;
    app.agents.launch_probed = true;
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

fn setup_active_dispatch_app(dark: bool) -> App {
    let mut app = blank_app(dark);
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
        mk_term("t68", Some("t66"), "/repo", "blocked", 300, true),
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
fn agents_sidebar_renders_waiting_banner_roots_and_exited_fold_light_and_dark() {
    let mut shots = Vec::new();
    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root_dir = sample_folder(if dark {
            "agents-sidebar-dark"
        } else {
            "agents-sidebar-light"
        });
        app.open_folder_now(&root_dir);
        app.show_agents_sidebar();
        app.relayout();

        let terms = vec![
            mk_term("t1", None, root_dir.to_str().unwrap(), "working", 100, true),
            mk_term("t2", Some("t1"), root_dir.to_str().unwrap(), "blocked", 200, true),
            mk_term("t3", None, root_dir.to_str().unwrap(), "done", 300, false),
        ];
        app.agents_hub().borrow_mut().replace_for_test(terms, 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);

        paint(&mut app);
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::JumpWaiting)),
            "dark={dark} should show waiting jump banner"
        );
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::ToggleExited(_))),
            "dark={dark} should show exited fold button"
        );
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t1")),
            "dark={dark} should show live root agent t1"
        );
        assert!(
            !app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t3")),
            "dark={dark} exited root t3 must be folded initially"
        );

        // 展开「已退出 1」后应显示 t3。
        let (fx, fy) = hit_center(&app, |t| matches!(t, AgentTarget::ToggleExited(_)));
        app.on_mouse_move(fx, fy);
        app.on_mouse_down(winit::event::MouseButton::Left);
        app.on_mouse_up(winit::event::MouseButton::Left);
        paint(&mut app);
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t3")),
            "dark={dark} expanded exited fold must show t3"
        );

        // 点击筛选框应命中 Target::AgentQuery。
        let q = app.agents.query_rect;
        assert_eq!(
            app.target_at(q.x + 12.0, q.y + q.h / 2.0),
            crate::app::input::mouse::Target::AgentQuery
        );

        // 切换到「所有工作区」分组范围也应正常渲染。
        app.show_all_workspaces_sidebar();
        paint(&mut app);
        assert_eq!(app.agents.scope, AgentScope::All);

        shots.push(
            app.frame
                .renderer
                .as_ref()
                .unwrap()
                .snapshot()
                .unwrap()
                .pixels
                .clone(),
        );
        let _ = std::fs::remove_dir_all(&root_dir);
    }
    assert_ne!(shots[0], shots[1], "light and dark sidebar snapshots must differ");
}

#[test]
fn agents_dispatch_tree_panel_renders_compact_beside_terminal_light_and_dark() {
    for dark in [false, true] {
        let mut app = setup_active_dispatch_app(dark);
        paint(&mut app);
        let hops = app
            .hits
            .agents
            .iter()
            .filter(|(_, t)| matches!(t, AgentTarget::HopNode(_)))
            .count();
        assert_eq!(hops, 3, "dark={dark} compact dispatch panel must render all 3 nodes");
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelClose)));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelDivider)));

        // 无 42px 信息栏，仅扣减一次右侧派发树面板宽度。
        let area = app.editor_terminal_area();
        let expected_w =
            app.layout.editor.w - app.agents.panel_width - winc_layout::agents::PANEL_DIVIDER_W;
        assert!(
            (area.w - expected_w).abs() < 1.0,
            "dark={dark} area.w={} expected={expected_w}",
            area.w
        );
        assert!(
            (area.y - app.layout.editor.y).abs() < 1.0,
            "dark={dark} area.y={} expected={}",
            area.y,
            app.layout.editor.y
        );
    }
}

#[test]
fn dispatch_tree_panel_hit_testing_scroll_and_hop_click() {
    use winit::event::MouseButton;

    let mut app = setup_active_dispatch_app(true);
    paint(&mut app);

    let area = app.editor_terminal_area();
    let (tx, ty) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    assert!(app.terminal_contains(tx, ty));
    assert_eq!(app.target_at(tx, ty), crate::app::input::mouse::Target::Terminal);

    let (hx, hy) = hit_center(&app, |t| matches!(t, AgentTarget::HopNode(a) if a == "t67"));
    assert!(!app.terminal_contains(hx, hy));
    match app.target_at(hx, hy) {
        crate::app::input::mouse::Target::Agent(idx) => {
            assert_eq!(app.hits.agents[idx].1, AgentTarget::HopNode("t67".into()));
        }
        other => panic!("expected Target::Agent(HopNode(t67)), got {other:?}"),
    }
    assert_eq!(
        app.scroll_target_at(hx, hy),
        crate::app::scroll::ScrollTarget::AgentsTreePanel
    );

    let (cx, cy) = hit_center(&app, |t| matches!(t, AgentTarget::PanelClose));
    match app.target_at(cx, cy) {
        crate::app::input::mouse::Target::Agent(idx) => {
            assert_eq!(app.hits.agents[idx].1, AgentTarget::PanelClose);
        }
        other => panic!("expected Target::Agent(PanelClose), got {other:?}"),
    }

    let (dx, dy) = hit_center(&app, |t| matches!(t, AgentTarget::PanelDivider));
    assert_eq!(
        app.target_at(dx, dy),
        crate::app::input::mouse::Target::AgentPanelDivider
    );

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
        app.find_agent_document("t66").is_some(),
        "opening t67 must keep t66 in its own tab"
    );
    assert!(
        app.hits.tabs.iter().any(|h| h.close.w > 0.0),
        "agent tabs must expose a clickable close button"
    );
}

#[test]
fn top_bar_agent_controls_bypass_titlebar_drag() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root_dir = sample_folder("agents-topbar-hits");
    app.open_folder_now(&root_dir);
    app.git.root = Some(root_dir.clone());
    app.show_agents_sidebar();

    let doc_id = attach_agent_tab(&mut app, "t1", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);
    app.agents.panel_open = false;

    let terms = vec![
        mk_term("t1", None, root_dir.to_str().unwrap(), "working", 100, true),
        mk_term("t2", Some("t1"), root_dir.to_str().unwrap(), "blocked", 200, true),
    ];
    app.agents_hub().borrow_mut().replace_for_test(terms, 1);
    app.agents_hub().borrow_mut().changes.insert_for_test(
        &root_dir,
        WorktreeDiffSummary {
            root: crate::app::agents::ownership::canonical(&root_dir),
            added: 12,
            deleted: 3,
            untracked: 0,
            includes_committed: false,
            base_ref: "HEAD".into(),
            files: Vec::new(),
        },
    );
    app.relayout();
    paint(&mut app);

    for target_pred in [
        (|t: &AgentTarget| matches!(t, AgentTarget::ChangesTab)) as fn(&AgentTarget) -> bool,
        |t: &AgentTarget| matches!(t, AgentTarget::ToggleSideBySide),
        |t: &AgentTarget| matches!(t, AgentTarget::PanelToggle),
    ] {
        let (bx, by) = hit_center(&app, target_pred);
        match app.target_at(bx, by) {
            crate::app::input::mouse::Target::Agent(_) => {}
            other => panic!("top-bar button must not be swallowed by TitleBar, got {other:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn agent_editor_terminal_size_matches_active_tab_area() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    app.show_agents_sidebar();
    app.agents.panel_open = true;
    app.relayout();

    // 1. 单节点：派发树不展开，终端占满宽度。
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![mk_term("solo", None, "/repo", "working", 100, true)], 1);
    let predicted_solo = app.agent_editor_terminal_size("solo");
    let solo_doc = attach_agent_tab(&mut app, "solo", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(solo_doc).unwrap();
    app.activate_tab(idx);
    app.relayout();
    assert!(!app.agents_dispatch_panel_visible());
    assert_eq!(predicted_solo, app.editor_terminal_size());

    // 2. 多节点：派发树展开，预测与实际尺寸一致（无 TERM_HEADER_H 偏差）。
    app.agents_hub().borrow_mut().replace_for_test(
        vec![
            mk_term("t66", None, "/repo", "working", 100, true),
            mk_term("t67", Some("t66"), "/repo", "done", 200, true),
        ],
        2,
    );
    let predicted_tree = app.agent_editor_terminal_size("t66");
    let tree_doc = attach_agent_tab(&mut app, "t66", 2);
    let tidx = app.editor.index_of(tree_doc).unwrap();
    app.activate_tab(tidx);
    app.relayout();
    assert!(app.agents_dispatch_panel_visible());
    assert_eq!(predicted_tree, app.editor_terminal_size());
}

#[test]
fn agent_terminal_hides_status_bar_breadcrumbs() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let doc_id = attach_agent_tab(&mut app, "t66", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);
    assert!(
        app.crumbs().is_empty(),
        "agent terminal must hide status crumb"
    );
}

#[test]
fn hc_remote_machines_render_in_rail_sidebar_and_picker() {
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

        app.show_all_workspaces_sidebar();
        app.relayout();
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
            .any(|(_, t)| matches!(t, AgentTarget::Machine(n) if n == "cage")));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { root: None, address } if address == "cage/t9")));

        // 切到远端工作区时侧栏保持展开并切到 Agent 视图。
        let hc_ws = winc_config::HcWorkspace {
            machine: "cage".into(),
            path: "/home/cage".into(),
        };
        app.activate_hc_workspace(hc_ws.clone());
        paint(&mut app);
        assert!(app.panels.sidebar.visible);
        assert_eq!(app.panels.sidebar.view, SidebarView::Agents);
        assert_eq!(app.agents.scope, AgentScope::RemoteWorkspace(hc_ws.clone()));
        assert!(app
            .hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::HcWorkspace(w) if w == &hc_ws)));

        // 打开 HC 远程主机面板和添加主机对话框。
        app.agents.connected = true;
        app.open_hc_machines_picker();
        paint(&mut app);
        app.close_picker();

        app.open_hc_machine_add_dialog(Some("u@vps".into()));
        paint(&mut app);
        app.close_form_dialog();

        let _ = std::fs::remove_dir_all(&root_dir);
    }
}

#[test]
fn side_by_side_shows_collapsed_dispatch_tree_button_on_right_pane() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root_dir = sample_folder("agents-side-by-side-tree-btn");
    app.open_folder_now(&root_dir);
    app.git.root = Some(root_dir.clone());
    app.show_agents_sidebar();

    let doc_id = attach_agent_tab(&mut app, "t1", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc_id).unwrap();
    app.activate_tab(idx);
    app.agents.panel_open = true;

    let mut t1 = mk_term("t1", None, root_dir.to_str().unwrap(), "working", 100, true);
    let mut t2 = mk_term("t2", Some("t1"), root_dir.to_str().unwrap(), "blocked", 200, true);
    t1.cwd = root_dir.clone();
    t2.cwd = root_dir.clone();
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![t1, t2], 1);
    app.agents_hub().borrow_mut().changes.insert_for_test(
        &root_dir,
        WorktreeDiffSummary {
            root: crate::app::agents::ownership::canonical(&root_dir),
            added: 8,
            deleted: 2,
            untracked: 0,
            includes_committed: false,
            base_ref: "HEAD".into(),
            files: vec![winc_editor::git::WorktreeChangedFile {
                path: root_dir.join("src/main.rs"),
                change: winc_editor::git::Change::Modified,
                added: 8,
                deleted: 2,
            }],
        },
    );
    app.relayout();
    app.toggle_agent_side_by_side();
    assert!(app.agents_side_by_side_active());
    assert!(!app.agents.panel_open);

    // 焦点在左侧 agent 窗格时：顶栏应同时出现「并排」与折叠后的「派发树」。
    paint(&mut app);
    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::ToggleSideBySide)),
        "left-focused side-by-side must show ToggleSideBySide"
    );
    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelToggle)),
        "left-focused side-by-side must show PanelToggle"
    );

    // 焦点切到右侧改动窗格时：顶栏仍应同时出现「并排」与折叠后的「派发树」。
    let right_pane = app
        .editor
        .panes
        .others
        .first()
        .map(|p| p.id)
        .expect("side-by-side must have a second pane");
    app.focus_pane(right_pane);
    app.relayout();
    paint(&mut app);
    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::ToggleSideBySide)),
        "right-focused side-by-side must show ToggleSideBySide"
    );
    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::PanelToggle)),
        "right-focused side-by-side must show PanelToggle"
    );

    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn all_workspaces_sidebar_groups_hc_workspaces_and_live_remote_shells() {
    use winc_agent::{Machine, MachineState};

    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root_dir = sample_folder("agents-all-hc-ws");
    app.open_folder_now(&root_dir);
    let hc_ws = winc_config::HcWorkspace {
        machine: "cage".into(),
        path: "/home/cage/proj".into(),
    };
    app.state
        .agents
        .remember_hc_workspace(&hc_ws.machine, &hc_ws.path);
    app.agents_hub().borrow_mut().set_machines_for_test(vec![Machine {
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
    }]);
    let mut shell = mk_term("cage/t9", None, "/home/cage", "running", 200, true);
    shell.reported = false;
    shell.argv = vec!["zsh".into()];
    shell.status = None;
    let in_ws = mk_term("cage/t10", None, "/home/cage/proj", "working", 300, true);
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![shell, in_ws], 1);
    app.agents_hub()
        .borrow_mut()
        .set_state_for_test(ConnectionState::Ready);

    app.show_all_workspaces_sidebar();
    app.relayout();
    paint(&mut app);

    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "cage/t10")),
        "All scope must include agent under pinned HC workspace"
    );
    assert!(
        app.hits
            .agents
            .iter()
            .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "cage/t9")),
        "All scope must include live remote shell consistent with Machine scope"
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn sidebar_scroll_clamps_before_first_paint_on_filter_or_fold() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root_dir = sample_folder("agents-scroll-clamp");
    app.open_folder_now(&root_dir);
    app.show_agents_sidebar();
    app.agents_hub().borrow_mut().replace_for_test(
        vec![mk_term(
            "t1",
            None,
            root_dir.to_str().unwrap(),
            "working",
            100,
            true,
        )],
        1,
    );
    app.agents_hub()
        .borrow_mut()
        .set_state_for_test(ConnectionState::Ready);
    app.agents.sidebar_scroll = 5000.0;
    app.relayout();
    paint(&mut app);

    assert_eq!(app.agents.sidebar_scroll, 0.0);
    let row = app
        .hits
        .agents
        .iter()
        .find(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t1"))
        .map(|(r, _)| *r)
        .expect("t1 row must be rendered in the very first frame after clamp");
    assert!(
        row.h > 0.0 && row.y >= app.agents.sidebar_area.y,
        "clamped row rect {row:?} must lie inside sidebar_area {:?}",
        app.agents.sidebar_area
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}

#[test]
fn virtual_changes_pill_triggers_tab_overflow_before_colliding() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root_dir = sample_folder("agents-pill-overflow");
    app.open_folder_now(&root_dir);
    app.git.root = Some(root_dir.clone());
    app.show_agents_sidebar();
    app.agents_hub().borrow_mut().changes.insert_for_test(
        &root_dir,
        WorktreeDiffSummary {
            root: crate::app::agents::ownership::canonical(&root_dir),
            added: 2308,
            deleted: 3885,
            untracked: 0,
            includes_committed: false,
            base_ref: "HEAD".into(),
            files: Vec::new(),
        },
    );
    for i in 0..8 {
        let idx = app.editor.new_untitled();
        app.editor.documents[idx].title = Some(format!("long_tab_name_{i}.rs"));
    }
    app.relayout();
    // 缩小标签栏宽度到刚好塞得下所有普通标签，但塞不下虚拟「改动」胶囊 + 新建按钮。
    let saved_w = app.layout.tabs.w;
    app.layout.tabs.w = 640.0;
    paint(&mut app);
    let plain_content = app.tabs.content - 100.0;
    if plain_content + 32.0 > app.layout.tabs.w {
        app.layout.tabs.w = saved_w;
    }
    app.layout.tabs.w = (app.tabs.content - 60.0).max(200.0);
    paint(&mut app);
    assert!(
        app.tabs.list.is_some(),
        "virtual changes pill must trigger overflow when combined width exceeds tab bar"
    );
    assert!(
        app.tabs.new_tab.right() <= app.layout.tabs.right() + 0.5,
        "new tab button {:?} must not overflow tab bar {:?}",
        app.tabs.new_tab,
        app.layout.tabs
    );
    let _ = std::fs::remove_dir_all(&root_dir);
}
