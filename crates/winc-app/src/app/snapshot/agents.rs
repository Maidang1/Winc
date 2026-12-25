//! 工作台外壳、侧栏列表、会话标签、并排与 HC 远程主机的离屏测试（明暗两套主题）。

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
fn spinner_redraws_only_its_own_area_and_keeps_hits() {
    let mut app = setup_active_dispatch_app(false);
    app.show_agents_sidebar();
    app.relayout();
    paint(&mut app);
    // 出现时的动画画完以后才会局部重画。
    for _ in 0..200 {
        if !app.animating() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        app.request_redraw();
        app.paint_now();
    }
    assert!(!app.animating());
    app.request_redraw();
    app.paint_now();
    let hits = app.hits.agents.len();
    let tabs = app.hits.tabs.len();
    let pixels = |app: &App| {
        let renderer = app.frame.renderer.as_ref().unwrap();
        renderer.snapshot().unwrap().pixels.clone()
    };
    let before = pixels(&app);

    // 整帧之后的几帧，不论渲染器是否还要整窗画，点击范围都不重复。
    for _ in 0..3 {
        app.frame.dirty = false;
        let areas = app.spin_for_test();
        assert!(!areas.is_empty());
        assert!(areas.iter().all(|r| r.w < 20.0), "{areas:?}");
        app.paint_now();
        assert!(app.last_frame_was_partial());
        assert_eq!(app.hits.agents.len(), hits);
        assert_eq!(app.hits.tabs.len(), tabs);
        assert!(pixels(&app) == before);
    }

    // 还有别的重画请求时画整帧。
    app.request_redraw();
    app.spin_for_test();
    app.paint_now();
    assert!(!app.last_frame_was_partial());
}

#[test]
fn terminal_output_redraws_only_the_changed_rows() {
    use winc_pty::protocol::{Frame, FromHelper, Line};

    let line = |text: String| Line {
        text: text.into(),
        ..Line::default()
    };
    let mut app = setup_active_dispatch_app(false);
    for (row, slot) in app.terminal.tabs[0].rows.iter_mut().take(10).enumerate() {
        *slot = line(format!("line {row}"));
    }
    paint(&mut app);
    for _ in 0..200 {
        if !app.animating() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        app.request_redraw();
        app.paint_now();
    }
    assert!(!app.animating());
    app.request_redraw();
    app.paint_now();
    let pixels = |app: &App| {
        let renderer = app.frame.renderer.as_ref().unwrap();
        renderer.snapshot().unwrap().pixels.clone()
    };
    let before = pixels(&app);

    let tab = &app.terminal.tabs[0];
    let frame = Frame {
        cols: tab.size.cols,
        rows: tab.rows.len() as u16,
        lines: vec![(3, line("changed".into()))],
        cursor: tab.cursor,
        modes: tab.modes,
        history: tab.history,
        ..Frame::default()
    };
    let (id, cursor) = (tab.id, tab.cursor.row);
    app.terminal_message(FromHelper::Frame { tab: id, frame });
    let area = app.terminal_change(id, &[3], true).unwrap();
    let rows = f32::from(cursor.abs_diff(3) + 2);
    assert!(area.1.h <= rows * app.fonts.terminal_line_height, "{area:?}");

    app.frame.dirty = false;
    app.redraw_terminal_for_test(area);
    app.paint_now();
    assert!(app.last_frame_was_partial());
    let partial = pixels(&app);
    assert!(partial != before);
    app.frame.renderer.as_mut().unwrap().invalidate();
    app.request_redraw();
    app.paint_now();
    assert!(!app.last_frame_was_partial());
    assert!(partial == pixels(&app));

    // 屏幕滚动时重画整个终端，仍然不画整窗。
    let scrolled = app.terminal_change(id, &[], false).unwrap();
    assert!(scrolled.1.h > area.1.h);
}

#[test]
fn agent_title_animation_does_not_change_the_visible_state() {
    let mut app = setup_active_dispatch_app(false);
    app.terminal.tabs[0].set_title("* working".into());
    let before = app.terminal.visible_state();
    app.terminal.tabs[0].set_title("+ working".into());
    assert_eq!(app.terminal.visible_state(), before);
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
                .any(|(_, t)| matches!(t, AgentTarget::WaitingList)),
            "dark={dark} should show the waiting count"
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

        // 点击命令框应命中 AgentTarget::Command；侧栏开关位于主卡片标签栏内。
        let cmd = app.layout.shell.command;
        assert!(matches!(
            app.target_at(cmd.x + 12.0, cmd.y + cmd.h / 2.0),
            crate::app::input::mouse::Target::Agent(idx)
                if matches!(app.hits.agents.get(idx), Some((_, AgentTarget::Command)))
        ));
        assert!(app.layout.top_bar.contains(
            app.layout.sidebar_button.x + 2.0,
            app.layout.sidebar_button.y + 2.0,
        ));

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
fn child_agents_are_nested_and_session_is_centered_light_and_dark() {
    for dark in [false, true] {
        let mut app = setup_active_dispatch_app(dark);
        app.panels.sidebar.visible = true;
        app.set_sidebar_view(SidebarView::Agents);
        app.agents.scope = AgentScope::All;
        app.relayout();
        paint(&mut app);
        // t68 在等用户处理，t66 自动展开，两个子 agent 都看得到；行背景等宽，与命令框左右对齐。
        let row_of = |addr: &str| {
            (app.hits.agents.iter())
                .find(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == addr))
                .map(|(r, _)| *r)
                .unwrap_or_else(|| panic!("dark={dark} {addr} must be listed"))
        };
        let (r66, r67, r68) = (row_of("t66"), row_of("t67"), row_of("t68"));
        assert!(r67.y > r66.y && r68.y > r67.y);
        assert_eq!(r66.x, app.layout.shell.command.x, "dark={dark}");
        assert_eq!(r67.x, r66.x, "dark={dark}");
        assert_eq!(r68.x, r66.x, "dark={dark}");
        // 子 agent 的折叠点击区比主任务向右缩进。
        let fold_x = (app.hits.agents.iter())
            .find(|(_, t)| matches!(t, AgentTarget::ToggleFold { address, .. } if address == "t66"))
            .map(|(r, _)| r.x)
            .expect("t66 fold hit");
        assert!(fold_x < r66.x + 10.0);

        let (area, editor) = (app.editor_terminal_area(), app.layout.editor);
        assert_eq!(area, editor, "dark={dark}");
    }
}

#[test]
fn folding_a_task_hides_its_children() {
    use winit::event::MouseButton;

    let mut app = setup_active_dispatch_app(true);
    app.panels.sidebar.visible = true;
    app.set_sidebar_view(SidebarView::Agents);
    app.agents.scope = AgentScope::All;
    app.relayout();
    paint(&mut app);
    let listed = |app: &App, addr: &str| {
        (app.hits.agents.iter())
            .any(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == addr))
    };
    assert!(listed(&app, "t67"));
    let (x, y) = hit_center(&app, |t| matches!(t, AgentTarget::ToggleFold { address, .. } if address == "t66"));
    app.on_mouse_move(x, y);
    app.on_mouse_down(MouseButton::Left);
    app.on_mouse_up(MouseButton::Left);
    paint(&mut app);
    assert!(!listed(&app, "t67"));
    assert!(listed(&app, "t66"));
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
        |t: &AgentTarget| matches!(t, AgentTarget::ToggleSplit),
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
    app.relayout();
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![mk_term("solo", None, "/repo", "working", 100, true)], 1);
    // 打开之前算出的大小与打开之后一致，不会再触发一次调整。
    let predicted = app.expected_agent_terminal_size();
    let doc = attach_agent_tab(&mut app, "solo", 1);
    app.terminal.group_at = 0;
    app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
    let idx = app.editor.index_of(doc).unwrap();
    app.activate_tab(idx);
    app.relayout();
    assert!(app.layout.crumb.h > 0.0);
    assert_eq!(predicted, app.editor_terminal_size());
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
fn hc_remote_machines_render_in_footer_sidebar_and_picker() {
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
            .any(|(_, t)| matches!(t, AgentTarget::OpenFolder)));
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

#[test]
fn workbench_preview_renders_all_states_light_and_dark() {
    let dump_dir = std::env::var_os("WINC_DUMP_PREVIEW_DIR").map(PathBuf::from);
    if let Some(dir) = &dump_dir {
        let _ = std::fs::create_dir_all(dir);
    }
    let save = |app: &App, name: &str| {
        let snap = app.frame.renderer.as_ref().unwrap().snapshot().unwrap();
        assert!(snap.pixels.iter().any(|&px| px != snap.pixels[0]));
        if let Some(dir) = &dump_dir {
            write_png(&dir.join(name), snap).unwrap();
        }
    };

    let build_scene = |dark: bool, name: &str| -> (App, PathBuf) {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root_dir = sample_folder(name);
        let _ = std::fs::write(
            root_dir.join("sidebar.rs"),
            "/// 绘制工作区侧栏：先铺渐变底色，再画 agent 列表和底部圆点。\npub fn draw_sidebar(app: &App, frame: &mut Frame) {\n    let p = app.palette();\n    let header_h = 50.0;\n    let row_h = 32.0;\n    let _ = (p, header_h, row_h);\n}\n",
        );
        let _ = std::fs::write(
            root_dir.join("palette.rs"),
            "pub struct Palette {\n    pub dark: bool,\n    pub card: u32,\n    pub accent: u32,\n}\n",
        );
        app.open_folder_now(&root_dir);
        app.git.root = Some(root_dir.clone());
        app.panels.sidebar.width = winc_layout::agents::shell::WORKBENCH_SIDEBAR_W;
        app.show_agents_sidebar();
        app.agents.scope = AgentScope::CurrentWorkspace;

        let now = crate::view::agents::now_ms();
        let mins = |m: u64| now.saturating_sub(m * 60_000);
        let cwd = root_dir.to_str().unwrap();
        let mut t68 = mk_term("t68", None, cwd, "working", mins(12), true);
        t68.title = "变基并发布 release/20261224".into();
        t68.argv = vec!["antigravity".into()];
        t68.status.as_mut().unwrap().app = Some("antigravity".into());
        t68.status.as_mut().unwrap().title = Some("变基并发布 release/20261224".into());
        t68.status.as_mut().unwrap().msg = Some("等待 3 个子任务返回".into());

        let mut t6d = mk_term("t6d", Some("t68"), cwd, "blocked", mins(1), true);
        t6d.title = "推送发布分支".into();
        t6d.status.as_mut().unwrap().title = Some("推送发布分支".into());
        t6d.status.as_mut().unwrap().msg = Some("权限：是否允许强制推送".into());

        let mut t6e = mk_term("t6e", Some("t68"), cwd, "working", mins(6), true);
        t6e.title = "运行发布前测试".into();
        t6e.argv = vec!["codex".into()];
        t6e.status.as_mut().unwrap().app = Some("codex".into());
        t6e.status.as_mut().unwrap().title = Some("运行发布前测试".into());
        t6e.status.as_mut().unwrap().msg = Some("cargo test --workspace".into());

        let mut t71 = mk_term("t71", Some("t68"), cwd, "done", mins(4), true);
        t71.title = "整理更新日志".into();
        t71.status.as_mut().unwrap().title = Some("整理更新日志".into());
        t71.status.as_mut().unwrap().msg = Some("已写入 CHANGELOG".into());

        let mut t72 = mk_term("t72", None, cwd, "working", mins(6), true);
        t72.title = "调整设置页文案".into();
        t72.status.as_mut().unwrap().title = Some("调整设置页文案".into());
        t72.status.as_mut().unwrap().msg = Some("编辑 settings.ftl".into());

        let mut t6b = mk_term("t6b", None, cwd, "idle", mins(180), true);
        t6b.title = "claude-code t6b".into();
        t6b.status.as_mut().unwrap().title = Some("claude-code t6b".into());
        t6b.status.as_mut().unwrap().msg = Some("空闲".into());

        let t99 = mk_term("t99", None, cwd, "done", mins(240), false);

        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![t68, t6d, t6e, t71, t72, t6b, t99], 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);
        app.agents_hub().borrow_mut().changes.insert_for_test(
            &root_dir,
            WorktreeDiffSummary {
                root: crate::app::agents::ownership::canonical(&root_dir),
                added: 12,
                deleted: 4,
                untracked: 1,
                includes_committed: false,
                base_ref: "HEAD".into(),
                files: Vec::new(),
            },
        );
        // 增加两个模拟工作区圆点，便于看底部圆点效果。
        app.state
            .agents
            .remember_hc_workspace("cage", "/home/cage/proj");
        app.state
            .agents
            .remember_hc_workspace("10.36.30.35", "/srv/app");

        let session_doc = attach_agent_tab(&mut app, "t68", 1);
        app.terminal.group_at = 0;
        app.terminal.tabs = std::mem::take(&mut app.terminal.groups[0].tabs);
        app.open_path(&root_dir.join("sidebar.rs"));
        app.open_path(&root_dir.join("palette.rs"));
        let session_idx = app.editor.index_of(session_doc).unwrap();
        app.activate_tab(session_idx);
        app.relayout();
        paint(&mut app);
        (app, root_dir)
    };

    // 1. Light & Dark Agent views
    for (dark, fname) in [(false, "light-agents.png"), (true, "dark-agents.png")] {
        let (app, dir) = build_scene(dark, if dark { "wb-dark" } else { "wb-light" });
        save(&app, fname);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 2. Light Files view (with active code file)
    {
        let (mut app, dir) = build_scene(false, "wb-files");
        app.show_list(SidebarView::Files);
        let idx = app.editor.tabs().iter().position(|d| {
            d.path
                .as_ref()
                .is_some_and(|p| p.ends_with("sidebar.rs"))
        });
        if let Some(i) = idx {
            app.activate_tab(i);
        }
        app.relayout();
        paint(&mut app);
        save(&app, "light-files.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 3. Dark Split view (session + code)
    {
        let (mut app, dir) = build_scene(true, "wb-split");
        app.toggle_session_split();
        app.relayout();
        paint(&mut app);
        save(&app, "dark-split.png");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 4. Light Collapsed sidebar
    {
        let (mut app, dir) = build_scene(false, "wb-collapsed");
        app.panels.sidebar.visible = false;
        app.panels.sidebar.motion = None;
        app.relayout();
        paint(&mut app);
        save(&app, "light-collapsed.png");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(unix)]
#[test]
fn switching_agents_keeps_the_previous_session_connected() {
    use winc_pty::protocol::ToHelper;

    let mut app = setup_active_dispatch_app(false);
    let dir = sample_folder("agents-switch-parked");
    let log = app.attach_recording_helper(&dir);
    let first = app.session_doc().unwrap();

    // 第一次打开 t67：新建一个连接，t66 藏起来但不断开。
    app.open_agent("t67");
    app.relayout();
    let second = app.find_agent_document("t67").expect("t67 应已打开");
    assert_eq!(app.session_doc(), Some(second));
    assert!(app.editor.is_detached(first));
    assert_eq!(app.open_agent_addresses(), ["t67"]);

    // 来回切换：显示原来的终端，不再新建，也不断开。
    for (address, doc, other) in [("t66", first, second), ("t67", second, first)] {
        app.open_agent(address);
        app.relayout();
        assert_eq!(app.editor.active().map(|d| d.id), Some(doc));
        assert_eq!(app.active_agent_address().as_deref(), Some(address));
        assert!(app.editor.is_detached(other));
        assert_eq!(app.session_tab_index(), Some(0));
    }
    let sent = app.sent_to_helper(&log);
    let spawned = sent.iter().filter(|m| matches!(m, ToHelper::Spawn { .. }));
    assert_eq!(spawned.count(), 1);
    assert!(!sent.iter().any(|m| matches!(m, ToHelper::Close { .. })));

    // 藏着的 t66 断开以后再打开：重新连接。
    let at = app.editor_terminal_group(first).unwrap();
    app.terminal.groups[at].tabs[0].ended = Some(crate::app::terminal::TabEnd::Disconnected);
    app.open_agent("t66");
    app.relayout();
    assert!(app.editor.document(first).is_none());
    assert_eq!(app.active_agent_address().as_deref(), Some("t66"));
    let sent = app.sent_to_helper(&log);
    let spawned = sent.iter().filter(|m| matches!(m, ToHelper::Spawn { .. }));
    assert_eq!(spawned.count(), 2);
}

#[cfg(unix)]
#[test]
fn parked_sessions_are_limited() {
    let mut app = setup_active_dispatch_app(false);
    let dir = sample_folder("agents-parked-limit");
    app.attach_recording_helper(&dir);
    let terms: Vec<_> = (66..80)
        .map(|i| mk_term(&format!("t{i}"), None, "/repo", "working", i, true))
        .collect();
    app.agents_hub().borrow_mut().replace_for_test(terms, 2);
    for i in 66..80 {
        app.open_agent(&format!("t{i}"));
        app.relayout();
    }
    // 最久没看的先断开，最近的仍连着。
    assert_eq!(app.agents.parked.len(), 8);
    assert!(app.find_agent_document("t66").is_none());
    assert!(app.find_agent_document("t78").is_some());
    assert_eq!(app.active_agent_address().as_deref(), Some("t79"));
    assert_eq!(app.terminal.tab_count(), 9);
}
