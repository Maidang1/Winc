//! 工作台外壳、侧栏列表、会话标签、并排与 HC 远程主机的离屏测试（明暗两套主题）。

use std::path::PathBuf;

use winc_agent::{ConnectionState, Status, Terminal};
use winc_editor::git::WorktreeDiffSummary;
use winc_layout::SidebarView;

use super::*;
use crate::app::agents::chat::ChatPart;
use crate::app::agents::{AgentScope, AgentTarget};

pub(in crate::app) fn mk_term(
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
fn empty_board_animates_locally_and_prefills_new_board() {
    use crate::app::agents::board::BoardPart;

    for (dark, name) in [(true, "board-empty-dark"), (false, "board-empty-light")] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        app.open_agent_boards();
        app.window.focused = true;
        app.config.ui_animations = Some(true);
        shoot_if_asked(&mut app, name);

        let new_board = |app: &App| {
            hit_center(app, |t| {
                matches!(t, AgentTarget::Board(BoardPart::NewBoard))
            })
        };
        let button = new_board(&app);
        let key = hit_center(&app, |t| {
            matches!(t, AgentTarget::Board(BoardPart::NewBoardWithAgent("codex")))
        });
        let hits = app.hits.agents.len();
        let sidebar = app.agents.empty_art;
        app.frame.dirty = false;
        let rects = app.spin_for_test();
        assert_eq!(rects.len(), 1);
        assert!(rects[0].contains(key.0, key.1) && rects[0].bottom() < button.1);
        let pixels = |app: &App| {
            app.frame
                .renderer
                .as_ref()
                .unwrap()
                .snapshot()
                .unwrap()
                .pixels
                .clone()
        };
        let before = pixels(&app);
        app.agents.board.empty_art.phase = 0.88;
        app.agents.board.empty_art.previous = None;
        app.paint_now();
        assert!(app.last_frame_was_partial());
        assert!(pixels(&app) != before);
        assert_eq!(app.hits.agents.len(), hits);
        assert_eq!(app.agents.empty_art, sidebar);
        assert_eq!(new_board(&app), button);

        for (focused, animations) in [(false, true), (true, false)] {
            app.window.focused = focused;
            app.config.ui_animations = Some(animations);
            app.request_redraw();
            app.paint_now();
            assert!(app.spin_for_test().is_empty());
            assert_eq!(app.agents.board.empty_art.phase, 0.88);
        }
        app.config.ui_animations = Some(true);
        click(&mut app, key);
        assert_eq!(
            app.agents.board.dialog.as_ref().unwrap().agent.as_deref(),
            Some("codex")
        );
        app.paint_now();
        assert!(app.spin_for_test().is_empty());
        app.press_board(BoardPart::DialogClose);
        app.paint_now();
        click(&mut app, button);
        let dialog = app.agents.board.dialog.as_ref().unwrap();
        assert!(dialog.is_new && dialog.agent.is_none());
    }
}

#[test]
fn empty_board_keeps_create_button_in_short_windows() {
    use crate::app::agents::board::BoardPart;

    let mut app = blank_app(false);
    enable_agents(&mut app);
    app.frame.renderer = Some(offscreen(&app, (320.0, 210.0), SCALE));
    app.open_agent_boards();
    app.window.focused = true;
    app.config.ui_animations = Some(true);
    paint(&mut app);
    assert!(app.spin_for_test().is_empty());
    let button = hit_center(&app, |t| {
        matches!(t, AgentTarget::Board(BoardPart::NewBoard))
    });
    assert!(app.layout.editor.contains(button.0, button.1));
    click(&mut app, button);
    assert!(app.agents.board.dialog.as_ref().unwrap().is_new);
}

#[test]
fn empty_sidebar_keeps_launch_hit_and_respects_motion_settings() {
    for (dark, name) in [(true, "agents-empty-dark"), (false, "agents-empty-light")] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root = sample_folder(name);
        app.open_folder_now(&root);
        app.panels.sidebar.width = if dark { 238.0 } else { 200.0 };
        app.show_agents_sidebar();
        app.agents.scope = AgentScope::CurrentWorkspace;
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(Vec::new(), 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);
        app.window.focused = true;
        app.config.ui_animations = Some(true);
        shoot_if_asked(&mut app, name);

        let launch = |app: &App| hit_center(app, |t| matches!(t, AgentTarget::LaunchMenu));
        let button = launch(&app);
        let area = app.agents.sidebar_area;
        assert!((area.x + area.w / 2.0 - button.0).abs() <= 1.0);
        let hits = app.hits.agents.len();
        app.frame.dirty = false;
        let rects = app.spin_for_test();
        assert_eq!(rects.len(), 1);
        assert!(rects[0].w <= area.w && rects[0].bottom() < button.1);
        // 推进相位，验证局部重绘不会挪动或重复登记启动按钮。
        app.agents.empty_art.phase = 0.42;
        app.agents.empty_art.previous = None;
        app.paint_now();
        assert!(app.last_frame_was_partial());
        assert_eq!(launch(&app), button);
        assert_eq!(app.hits.agents.len(), hits);

        let mut frozen = app.agents.empty_art;
        frozen.previous = None;
        for (focused, animations) in [(false, true), (true, false)] {
            app.window.focused = focused;
            app.config.ui_animations = Some(animations);
            app.request_redraw();
            app.paint_now();
            assert!(app.spin_for_test().is_empty());
            assert_eq!(app.agents.empty_art, frozen);
            assert_eq!(launch(&app), button);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn empty_sidebar_dock_keys_hover_without_shifting_launch_button() {
    let mut app = blank_app(true);
    enable_agents(&mut app);
    let root = sample_folder("agents-empty-dock");
    app.open_folder_now(&root);
    app.panels.sidebar.width = 264.0;
    app.show_agents_sidebar();
    app.agents.scope = AgentScope::CurrentWorkspace;
    app.agents.launch_probed = true;
    app.agents.launch_commands = vec![
        crate::app::agents::open::AgentLaunchItem {
            label: "claude-code".to_owned(),
            command: "claude".to_owned(),
            icon: Some("claude"),
        },
        crate::app::agents::open::AgentLaunchItem {
            label: "codex".to_owned(),
            command: "codex".to_owned(),
            icon: Some("codex"),
        },
        crate::app::agents::open::AgentLaunchItem {
            label: "antigravity".to_owned(),
            command: "antigravity".to_owned(),
            icon: Some("antigravity"),
        },
    ];
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(Vec::new(), 1);
    app.agents_hub()
        .borrow_mut()
        .set_state_for_test(ConnectionState::Ready);
    app.window.focused = true;
    app.config.ui_animations = Some(true);
    paint(&mut app);

    let launch = |app: &App| hit_center(app, |t| matches!(t, AgentTarget::LaunchMenu));
    let button = launch(&app);
    let dock_hits: Vec<(cpui_render::Rect, AgentTarget)> = app
        .hits
        .agents
        .iter()
        .filter(|(_, t)| matches!(t, AgentTarget::LaunchCommand { .. }))
        .cloned()
        .collect();
    assert_eq!(dock_hits.len(), 3);
    assert!(dock_hits.iter().all(|(r, _)| r.bottom() < button.1));

    let codex_key = dock_hits[1].1.key();
    app.pointer.hover = Hover::Agent(codex_key);
    app.request_redraw();
    paint(&mut app);
    assert_eq!(launch(&app), button);
    let _ = std::fs::remove_dir_all(root);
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
        text,
        ..Line::default()
    };
    let mut app = setup_active_dispatch_app(false);
    app.set_agent_chat("t66", false);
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
    assert!(
        area.1.h <= rows * app.fonts.terminal_line_height,
        "{area:?}"
    );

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
            mk_term(
                "t2",
                Some("t1"),
                root_dir.to_str().unwrap(),
                "blocked",
                200,
                true,
            ),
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
            app.hits.agents.iter().any(
                |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t1")
            ),
            "dark={dark} should show live root agent t1"
        );
        assert!(
            !app.hits.agents.iter().any(
                |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t3")
            ),
            "dark={dark} exited root t3 must be folded initially"
        );

        // 展开「已退出 1」后应显示 t3。
        let (fx, fy) = hit_center(&app, |t| matches!(t, AgentTarget::ToggleExited(_)));
        app.on_mouse_move(fx, fy);
        app.on_mouse_down(winit::event::MouseButton::Left);
        app.on_mouse_up(winit::event::MouseButton::Left);
        paint(&mut app);
        assert!(
            app.hits.agents.iter().any(
                |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t3")
            ),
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
    assert_ne!(
        shots[0], shots[1],
        "light and dark sidebar snapshots must differ"
    );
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
                .find(
                    |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == addr),
                )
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
    let (x, y) = hit_center(
        &app,
        |t| matches!(t, AgentTarget::ToggleFold { address, .. } if address == "t66"),
    );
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
        mk_term(
            "t2",
            Some("t1"),
            root_dir.to_str().unwrap(),
            "blocked",
            200,
            true,
        ),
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
    app.agents_hub().borrow_mut().replace_for_test(
        vec![mk_term("solo", None, "/repo", "working", 100, true)],
        1,
    );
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
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::OpenFolder))
        );
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::Machine(n) if n == "cage"))
        );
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
        assert!(
            app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::HcWorkspace(w) if w == &hc_ws))
        );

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
    app.agents_hub()
        .borrow_mut()
        .set_machines_for_test(vec![Machine {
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
        app.hits.agents.iter().any(
            |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "cage/t10")
        ),
        "All scope must include agent under pinned HC workspace"
    );
    assert!(
        app.hits.agents.iter().any(
            |(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "cage/t9")
        ),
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
        let idx = app
            .editor
            .tabs()
            .iter()
            .position(|d| d.path.as_ref().is_some_and(|p| p.ends_with("sidebar.rs")));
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

/// 在 `dir` 中写出 Claude Code 的会话文件，前台进程号为 `pid`。
fn write_claude_session(dir: &std::path::Path, pid: u32, lines: &[&str]) {
    let folder = dir.join("projects/-repo");
    std::fs::create_dir_all(dir.join("sessions")).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        dir.join(format!("sessions/{pid}.json")),
        r#"{"sessionId":"aaaa-1111"}"#,
    )
    .unwrap();
    std::fs::write(folder.join("aaaa-1111.jsonl"), lines.join("\n") + "\n").unwrap();
}

const CHAT: [&str; 11] = [
    r#"{"type":"user","message":{"content":"启动时偶尔会卡两秒，帮我看看是哪里慢，\n顺便把结论写成表格"}}"#,
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"先看启动路径，再量一下各阶段的耗时。"},{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"/repo/src/main.rs"}}]}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"ok"}]}}"#,
    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"g","name":"Grep","input":{"pattern":"load_config"}},{"type":"tool_use","id":"b","name":"Bash","input":{"command":"cargo test --workspace","description":"运行全部测试"}}]}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"g","content":"ok"},{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"failed"}]}}"#,
    r###"{"type":"assistant","message":{"content":[{"type":"text","text":"## 结论\n\n卡顿来自**同步读取** `config.toml`，和 [渲染器](https://example.com) 无关：\n\n1. 主线程等磁盘，最长 **1.9 秒**\n2. 首帧因此推迟，`first_frame` 之前没有任何绘制\n\n```rust\n// 放到后台线程读取\nlet config = std::thread::spawn(move || load_config(&path)).join().expect(\"config thread panicked while loading\");\n```\n\n| 阶段 | 修改前 | 修改后 |\n| --- | --- | --- |\n| 读配置 | 1.9 s | **0.2 s** |\n| 首帧 | 40 ms | 38 ms |"}]}}"###,
    r#"{"type":"user","message":{"content":"可以，改吧"}}"#,
    r#"{"type":"assistant","message":{"content":[{"type":"text","text":"好，先改 `src/config.rs`。"}]}}"#,
    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"d","name":"Read","input":{"file_path":"/repo/src/config.rs"}}]}}"#,
    r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"d","content":"ok"}]}}"#,
    r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"c","name":"Edit","input":{"file_path":"/repo/src/config.rs"}}]}}"#,
];

pub(in crate::app) fn chat_app(dark: bool, dir: &std::path::Path) -> App {
    let mut app = setup_active_dispatch_app(dark);
    let mut term = mk_term("t66", None, "/repo", "working", 100, true);
    term.foreground = Some(winc_agent::Foreground {
        name: "claude".into(),
        argv: term.argv.clone(),
        cwd: term.cwd.clone(),
        pid: Some(4242),
    });
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![term], 2);
    write_claude_session(dir, 4242, &CHAT);
    app.relayout();
    paint(&mut app);
    assert_eq!(app.shown_chat().unwrap().1, "t66");
    let toggle = |t: &AgentTarget| matches!(t, AgentTarget::SessionView { chat: true, .. });
    let at = hit_center(&app, toggle);
    click(&mut app, at);
    app.load_chat_for_test("t66", 4242, &[dir.to_path_buf()]);
    app.settle_focus();
    paint(&mut app);
    app
}

#[test]
fn session_switches_between_chat_and_terminal() {
    use crate::app::Focus;
    use winit::keyboard::{Key, NamedKey};

    for dark in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = chat_app(dark, dir.path());
        let doc = app.editor.active().unwrap().id;
        assert_eq!(app.focus, Focus::AgentChat);
        assert_eq!(app.shown_chat(), Some((doc, "t66".to_owned())));
        assert_eq!(app.shown_chat_view().unwrap().rows.len(), 10);

        // 画面上是对话时，鼠标操作不会落到下面的终端。
        let list = app.shown_chat_view().unwrap().list;
        let (x, y) = (list.x + list.w / 2.0, list.y + list.h / 2.0);
        assert!(!app.terminal_contains(x, y));
        app.edit_field(|f| f.insert("第一行\n第二行"));
        shoot_if_asked(
            &mut app,
            &format!("agents-chat-{}", if dark { "dark" } else { "light" }),
        );

        // `⇧Enter` 换行。没有连接时发送失败，文字留在输入框里。
        app.chat_key(&Key::Named(NamedKey::Enter), false, true);
        app.edit_field(|f| f.insert("第三行"));
        app.chat_key(&Key::Named(NamedKey::Enter), false, false);
        let view = app.shown_chat_view().unwrap();
        assert_eq!(view.field.text(), "第一行\n第二行\n第三行");
        assert!(view.outgoing.is_empty());
        assert!(view.note.is_some());

        // 点「终端」切回去，焦点回到终端；草稿保留。
        paint(&mut app);
        let toggle = |t: &AgentTarget| matches!(t, AgentTarget::SessionView { chat: false, .. });
        let at = hit_center(&app, toggle);
        click(&mut app, at);
        app.settle_focus();
        paint(&mut app);
        assert_eq!(app.focus, Focus::Terminal);
        assert!(app.shown_chat().is_none());
        assert!(app.terminal_contains(x, y));
        assert!(app.state.agents.prefer_terminal);
        app.toggle_agent_chat();
        assert!(!app.state.agents.prefer_terminal);
        assert_eq!(app.focus, Focus::AgentChat);
        assert_eq!(
            app.shown_chat_view().unwrap().field.text(),
            "第一行\n第二行\n第三行"
        );
    }
}

#[test]
fn chat_scrolls_and_follows_new_content_only_at_the_bottom() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let long: Vec<String> = (0..60)
        .map(|i| format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"第 {i} 段"}}]}}}}"#))
        .collect();
    let file = dir.path().join("projects/-repo/aaaa-1111.jsonl");
    let mut text = std::fs::read_to_string(&file).unwrap() + &long[..40].join("\n") + "\n";
    std::fs::write(&file, &text).unwrap();
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.rows.len(), 50);
    let bottom = view.content_h - view.list.h;
    assert!(bottom > 0.0 && (view.scroll - bottom).abs() < 1.0);

    // 往上翻以后，新内容不会把画面带走；滚回底部后重新跟随。
    app.scroll_chat(false, -300.0);
    paint(&mut app);
    let held = app.shown_chat_view().unwrap().scroll;
    app.toggle_agent_chat();
    app.toggle_agent_chat();
    paint(&mut app);
    assert_eq!(app.shown_chat_view().unwrap().scroll, held);
    text += &(long[40..].join("\n") + "\n");
    std::fs::write(&file, &text).unwrap();
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.rows.len(), 70);
    assert!((view.scroll - held).abs() < 0.5);
    app.scroll_chat(false, 100_000.0);
    assert!(app.shown_chat_view().unwrap().stick);

    // 局部重画不重复登记点击范围。
    app.request_redraw();
    app.paint_now();
    let hits = app.hits.agents.len();
    for _ in 0..3 {
        app.frame.dirty = false;
        app.spin_for_test();
        app.paint_now();
        assert_eq!(app.hits.agents.len(), hits);
    }
}

#[test]
fn chat_is_offered_only_where_it_can_work_and_blocks_sending_while_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    assert!(app.chat_supported("t66"));
    app.edit_field(|f| f.insert("继续"));
    let mut waiting = mk_term("t66", None, "/repo", "blocked", 100, true);
    waiting.status.as_mut().unwrap().msg = Some("运行 git push origin main？".into());
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![waiting], 2);
    shoot_if_asked(&mut app, "agents-chat-blocked");
    app.submit_chat();
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.field.text(), "继续");
    assert!(view.outgoing.is_empty());

    // 缺少前台进程的远端会话、已退出的会话和其他程序只有终端。
    let mut codex = mk_term("t70", None, "/repo", "working", 1, true);
    codex.argv = vec!["amp".into()];
    codex.status.as_mut().unwrap().app = Some("amp".into());
    let ended = mk_term("t66", None, "/repo", "done", 100, false);
    let remote = mk_term("devbox/t1", None, "/repo", "working", 1, true);
    let mut active = mk_term("devbox/t2", None, "/repo", "working", 1, true);
    active.foreground = Some(winc_agent::Foreground {
        name: "claude".into(),
        argv: vec!["claude".into()],
        cwd: "/repo".into(),
        pid: Some(4242),
    });
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![codex, ended, remote, active], 3);
    assert!(app.chat_supported("devbox/t2"));
    for address in ["t70", "t66", "devbox/t1"] {
        assert!(!app.chat_supported(address), "{address}");
    }
    app.settle_focus();
    assert_eq!(app.focus, crate::app::Focus::Terminal);
}

fn press_chat_part(app: &mut App, pred: impl Fn(&ChatPart) -> bool) {
    let at = hit_center(
        app,
        |t| matches!(t, AgentTarget::Chat { part, .. } if pred(part)),
    );
    click(app, at);
    paint(app);
}

#[test]
fn chat_buttons_fold_tools_copy_and_return_to_the_latest() {
    use crate::app::agents::chat::{Block, blocks};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    app.scroll_chat(false, -100_000.0);
    paint(&mut app);

    // 第一轮已经结束，过程收成一行，展开后才看到各步。
    let folded = app.shown_chat_view().unwrap().content_h;
    press_chat_part(&mut app, |p| matches!(p, ChatPart::Fold(_)));
    assert!(app.shown_chat_view().unwrap().content_h > folded + 40.0);

    // 第一组有三次工具调用，展开后多出三行，与下文的间距也大一些。
    let before = app.shown_chat_view().unwrap().content_h;
    let tools = |app: &App| {
        let view = app.shown_chat_view().unwrap();
        blocks(&view.rows, true, |_| true)
            .iter()
            .find_map(|b| match b {
                Block::Tools { key, .. } => Some(*key),
                _ => None,
            })
            .unwrap()
    };
    let group = tools(&app);
    press_chat_part(&mut app, |p| *p == ChatPart::Fold(group));
    shoot_if_asked(&mut app, "agents-chat-open");
    let after = app.shown_chat_view().unwrap().content_h;
    assert!((after - before - 82.0).abs() < 0.5, "{before} {after}");
    press_chat_part(&mut app, |p| *p == ChatPart::Fold(group));
    assert!((app.shown_chat_view().unwrap().content_h - before).abs() < 0.5);

    press_chat_part(&mut app, |p| matches!(p, ChatPart::CopyCode(..)));
    let code = app.clipboard_text().unwrap();
    assert!(
        code.starts_with("// 放到后台线程读取\nlet config"),
        "{code}"
    );
    assert!(!code.contains("```"));

    // 一轮最后的回复下面有复制按钮，还在进行的一轮没有。
    let copies = |app: &App| {
        let rows = &app.shown_chat_view().unwrap().rows;
        (app.hits.agents.iter())
            .filter(|(_, t)| {
                matches!(
                    t,
                    AgentTarget::Chat {
                        part: ChatPart::Copy(i),
                        ..
                    } if matches!(&*rows[*i].item, winc_agent::transcript::ChatItem::Assistant(_))
                )
            })
            .count()
    };
    assert_eq!(copies(&app), 1);
    if app.shown_chat_view().unwrap().stick {
        app.scroll_chat(false, -100_000.0);
    }
    paint(&mut app);
    press_chat_part(&mut app, |p| *p == ChatPart::Latest);
    assert!(app.shown_chat_view().unwrap().stick);

    // 运行中、输入框空着时是停止按钮，有文字后换成发送。
    let has = |app: &App, want: ChatPart| {
        (app.hits.agents.iter())
            .any(|(_, t)| matches!(t, AgentTarget::Chat { part, .. } if *part == want))
    };
    assert!(has(&app, ChatPart::Stop) && !has(&app, ChatPart::Send));
    app.edit_field(|f| f.insert("好"));
    paint(&mut app);
    assert!(!has(&app, ChatPart::Stop) && has(&app, ChatPart::Send));
}

#[test]
fn chat_finished_turn_shows_steps_changes_and_hover_actions() {
    use crate::app::agents::chat::{Block, blocks};
    let lines = [
        r#"{"type":"user","timestamp":"2026-01-02T03:00:00Z","message":{"content":"启动太慢了，把读配置放到后台线程"}}"#,
        r#"{"type":"assistant","timestamp":"2026-01-02T03:00:05Z","message":{"content":[{"type":"thinking","thinking":"**先确认耗时**\n再决定怎么改"},{"type":"text","text":"先量一下耗时，再改读取的地方。"},{"type":"tool_use","id":"a","name":"Read","input":{"file_path":"/repo/src/main.rs"}},{"type":"tool_use","id":"b","name":"Grep","input":{"pattern":"load_config"}}]}}"#,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"x"},{"type":"tool_result","tool_use_id":"b","content":"src/main.rs:12: load_config()"}]}}"#,
        r##"{"type":"assistant","timestamp":"2026-01-02T03:01:00Z","message":{"content":[{"type":"text","text":"改成后台读取。"},{"type":"tool_use","id":"c","name":"Edit","input":{"file_path":"/repo/src/config.rs","old_string":"let config = load_config(&path);\nrun(config);","new_string":"let config = std::thread::spawn(move || load_config(&path));\nlet config = config.join().unwrap_or_default();\nrun(config);"}},{"type":"tool_use","id":"d","name":"Write","input":{"file_path":"/repo/tests/startup.rs","content":"#[test]\nfn starts() {}\n"}},{"type":"tool_use","id":"e","name":"Bash","input":{"command":"cargo test --workspace","description":"运行全部测试"}}]}}"##,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"ok"}]},"toolUseResult":{"structuredPatch":[{"lines":["-let config = load_config(&path);","+let config = std::thread::spawn(move || load_config(&path));","+let config = config.join().unwrap_or_default();"," run(config);"]}]}}"#,
        r##"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"d","content":"ok"}]},"toolUseResult":{"type":"create","content":"#[test]\nfn starts() {}\n","structuredPatch":[]}}"##,
        r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"e","content":"running 2 tests\ntest starts ... ok\ntest loads ... ok\n\ntest result: ok. 2 passed; 0 failed"}]}}"#,
        r#"{"type":"assistant","timestamp":"2026-01-02T03:02:34Z","message":{"content":[{"type":"text","text":"首帧不再等磁盘，配置在后台线程里读取，全部测试通过。"}]}}"#,
    ];
    for dark in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = chat_app(dark, dir.path());
        let idle = mk_term("t66", None, "/repo", "idle", 100, true);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![idle], 2);
        write_claude_session(dir.path(), 4242, &lines);
        app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
        paint(&mut app);
        let mode = if dark { "dark" } else { "light" };
        shoot_if_asked(&mut app, &format!("agents-chat-turn-{mode}"));

        let find = |app: &App, pick: fn(&Block) -> Option<usize>| {
            let rows = &app.shown_chat_view().unwrap().rows;
            blocks(rows, false, |_| true).iter().find_map(pick).unwrap()
        };
        let worked = |b: &Block| match b {
            Block::Worked { key, ms, .. } => {
                assert_eq!(*ms, Some(154_000));
                Some(*key)
            }
            _ => None,
        };
        let changes = |b: &Block| match b {
            Block::Changes { range, .. } => Some(range.end),
            _ => None,
        };
        let end = find(&app, changes);
        let files = app.shown_chat_view().unwrap().turn_changes(0..end);
        let files: Vec<_> = (files.iter())
            .map(|c| (c.file.path.as_str(), c.file.added, c.file.removed))
            .collect();
        assert_eq!(
            files,
            [
                ("/repo/src/config.rs", 2, 1),
                ("/repo/tests/startup.rs", 2, 0)
            ]
        );

        // 展开过程，再展开各组和其中的编辑、命令，高度逐次增加。
        let mut h = app.shown_chat_view().unwrap().content_h;
        let key = find(&app, worked);
        app.press_chat("t66", ChatPart::Fold(key));
        let view = app.shown_chat_view().unwrap();
        let groups: Vec<usize> = blocks(&view.rows, false, |_| true)
            .iter()
            .filter_map(|b| match b {
                Block::Tools { key, .. } => Some(*key),
                _ => None,
            })
            .collect();
        let cards: Vec<usize> = (0..view.rows.len())
            .filter(|&i| view.tool_card(i).is_some())
            .map(|i| view.tool_key(i))
            .collect();
        assert_eq!((groups.len(), cards.len()), (2, 4));
        for key in groups.into_iter().chain(cards) {
            app.press_chat("t66", ChatPart::Fold(key));
            paint(&mut app);
            let now = app.shown_chat_view().unwrap().content_h;
            assert!(now > h, "{h} -> {now}");
            h = now;
        }
        app.scroll_chat(false, 100_000.0);
        shoot_if_asked(&mut app, &format!("agents-chat-steps-{mode}"));

        // 鼠标移到用户消息上才显示它的操作按钮。
        app.scroll_chat(false, -100_000.0);
        paint(&mut app);
        let (user, rect) = app.shown_chat_view().unwrap().hover_rows[0];
        assert_eq!(app.shown_chat_view().unwrap().hover_row, None);
        app.pointer.cursor_inside = true;
        app.on_mouse_move(rect.x + 40.0, rect.y + 8.0);
        assert_eq!(app.shown_chat_view().unwrap().hover_row, Some(user));
        shoot_if_asked(&mut app, &format!("agents-chat-hover-{mode}"));
    }
}

#[test]
fn chat_fits_narrow_windows_and_long_messages() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let long: String = (0..30).map(|i| format!("第 {i} 行日志\\n")).collect();
    let line = format!(r#"{{"type":"user","message":{{"content":"{long}"}}}}"#);
    write_claude_session(dir.path(), 4242, &[&line]);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);
    let folded = app.shown_chat_view().unwrap().content_h;
    press_chat_part(&mut app, |p| matches!(p, ChatPart::Fold(_)));
    assert!(app.shown_chat_view().unwrap().content_h > folded + 300.0);

    let empty = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(empty.path().join("sessions")).unwrap();
    std::fs::write(
        empty.path().join("sessions/4242.json"),
        r#"{"sessionId":"bbbb-2222"}"#,
    )
    .unwrap();
    app.load_chat_for_test("t66", 4242, &[empty.path().to_path_buf()]);
    shoot_if_asked(&mut app, "agents-chat-empty");
    assert!(app.shown_chat_view().unwrap().rows.is_empty());
}

#[test]
fn every_chat_agent_is_offered_under_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let programs = ["claude", "codex", "agy", "pi", "omp", "opencode", "grok"];
    let names = [
        "Claude",
        "Codex",
        "Antigravity",
        "pi",
        "omp",
        "OpenCode",
        "Grok",
    ];
    for (program, name) in programs.into_iter().zip(names) {
        // 不上报状态的 agent 按前台程序识别。
        let mut term = mk_term("t66", None, "/repo", "working", 100, true);
        term.argv = vec!["zsh".into()];
        term.status = None;
        term.reported = false;
        term.foreground = Some(winc_agent::Foreground {
            name: program.into(),
            argv: vec![program.into()],
            cwd: "/repo".into(),
            pid: Some(4242),
        });
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![term], 2);
        assert!(app.chat_supported("t66"), "{program}");
        assert_eq!(app.chat_agent_label("t66"), name);
    }

    // 工具还没结束又不知道状态：可能在等确认，文字留在输入框里不发送。
    app.edit_field(|f| f.insert("继续"));
    app.submit_chat();
    let view = app.shown_chat_view_mut().unwrap();
    assert_eq!(view.field.text(), "继续");
    assert!(view.outgoing.is_empty());
    assert!(
        view.note
            .as_deref()
            .is_some_and(|note| note.contains("Grok"))
    );
    view.note = None;
    view.rows.clear();
    view.phase = crate::app::agents::chat::Phase::Unsure;
    shoot_if_asked(&mut app, "agents-chat-unsure");
}

#[test]
fn agents_sidebar_shows_launch_row_when_non_empty() {
    use crate::app::agents::AgentLaunchItem;
    use crate::app::input::context_menu::MenuTarget;
    use winc_layout::agents::list::ROOT_H;

    for dark in [false, true] {
        let mut app = blank_app(dark);
        enable_agents(&mut app);
        let root_dir = sample_folder(if dark {
            "agents-launch-row-dark"
        } else {
            "agents-launch-row-light"
        });
        app.open_folder_now(&root_dir);
        app.show_agents_sidebar();
        app.agents.launch_commands = vec![AgentLaunchItem {
            label: "claude-code".into(),
            command: "claude".into(),
            icon: Some("claude"),
        }];
        let terms = vec![mk_term(
            "t1",
            None,
            root_dir.to_str().unwrap(),
            "working",
            100,
            true,
        )];
        app.agents_hub().borrow_mut().replace_for_test(terms, 1);
        app.agents_hub()
            .borrow_mut()
            .set_state_for_test(ConnectionState::Ready);
        app.relayout();
        paint(&mut app);

        let t1 = app
            .hits
            .agents
            .iter()
            .find(|(_, t)| matches!(t, AgentTarget::OpenAgent { address, .. } if address == "t1"))
            .map(|(r, _)| *r)
            .unwrap_or_else(|| panic!("dark={dark} t1 row must be present"));
        let launch = app
            .hits
            .agents
            .iter()
            .find(|(_, t)| matches!(t, AgentTarget::LaunchMenu))
            .map(|(r, _)| *r)
            .unwrap_or_else(|| panic!("dark={dark} LaunchMenu row must be present"));
        assert_eq!(launch.x, app.layout.shell.command.x, "dark={dark}");
        assert_eq!(launch.h, ROOT_H, "dark={dark}");
        assert!(launch.y > t1.y, "dark={dark} launch={launch:?} t1={t1:?}");

        let center = (launch.x + launch.w / 2.0, launch.y + launch.h / 2.0);
        app.on_mouse_move(center.0, center.1);
        app.on_mouse_down(winit::event::MouseButton::Left);
        app.on_mouse_up(winit::event::MouseButton::Left);
        let menu =
            app.overlays.context_menu.as_ref().unwrap_or_else(|| {
                panic!("dark={dark} clicking LaunchMenu should open context menu")
            });
        assert!(matches!(menu.target, MenuTarget::AgentLaunch));
        assert!(
            !menu.entries.is_empty(),
            "dark={dark} menu entries must be non-empty"
        );

        app.overlays.context_menu = None;
        app.agents.query.set_text("t1");
        paint(&mut app);
        assert!(
            !app.hits
                .agents
                .iter()
                .any(|(_, t)| matches!(t, AgentTarget::LaunchMenu)),
            "dark={dark} LaunchMenu row should be hidden while filtering"
        );
        let _ = std::fs::remove_dir_all(&root_dir);
    }
}

#[test]
fn chat_composer_toolbar_renders_meta_and_opens_menus() {
    use crate::app::input::context_menu::MenuTarget;

    for dark in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = chat_app(dark, dir.path());
        let idle = mk_term("t66", None, "/repo", "idle", 100, true);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![idle], 2);
        let file = dir.path().join("projects/-repo/aaaa-1111.jsonl");
        let extra = [
            r#"{"type":"user","permissionMode":"auto","effort":"medium","message":{"content":"再来"}}"#,
            r#"{"type":"assistant","requestedModel":"claude-opus-4-6","message":{"usage":{"input_tokens":2000,"cache_read_input_tokens":318000},"content":[{"type":"text","text":"好的"}]}}"#,
        ];
        let text = std::fs::read_to_string(&file).unwrap() + &extra.join("\n") + "\n";
        std::fs::write(&file, text).unwrap();
        app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
        paint(&mut app);

        let view = app.shown_chat_view().unwrap();
        assert_eq!(view.meta.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(view.meta.effort.as_deref(), Some("medium"));
        assert_eq!(view.meta.permission.as_deref(), Some("auto"));
        assert_eq!(view.meta.context_tokens, Some(320_000));
        assert!(
            app.hits.agents.iter().any(|(_, t)| matches!(
                t,
                AgentTarget::Chat {
                    part: ChatPart::Suggestion(0),
                    ..
                }
            )),
            "dark={dark} idle empty composer should show suggestion pills"
        );
        shoot_if_asked(
            &mut app,
            &format!("agents-chat-alma-{}", if dark { "dark" } else { "light" }),
        );

        // 点击 ✨ 切换建议胶囊显示状态。
        press_chat_part(&mut app, |p| *p == ChatPart::QuickActions);
        assert!(
            !app.hits.agents.iter().any(|(_, t)| matches!(
                t,
                AgentTarget::Chat {
                    part: ChatPart::Suggestion(0),
                    ..
                }
            )),
            "dark={dark} toggling QuickActions should hide suggestion pills"
        );
        press_chat_part(&mut app, |p| *p == ChatPart::QuickActions);

        for part in [ChatPart::ModelMenu, ChatPart::EffortMenu] {
            press_chat_part(&mut app, |p| *p == part);
            let picker = app.shown_chat_view().unwrap().picker.as_ref().unwrap();
            assert_eq!(picker.kind.button(), part);
            assert!(!picker.rows.is_empty());
            press_chat_part(&mut app, |p| *p == part);
        }
        press_chat_part(&mut app, |p| *p == ChatPart::PermissionMenu);
        let menu = app.overlays.context_menu.take().unwrap();
        assert!(matches!(menu.target, MenuTarget::ChatPermission(_)));
        assert!(!menu.entries.is_empty());
        paint(&mut app);

        let (rect, _) = app
            .hits
            .agents
            .iter()
            .find(|(_, t)| {
                matches!(
                    t,
                    AgentTarget::Chat {
                        part: ChatPart::ContextMenu,
                        ..
                    }
                )
            })
            .unwrap();
        assert!(matches!(app.agent_context_target(rect.x + 1., rect.y + 1.),
            Some(MenuTarget::ChatContext(addr)) if addr == "t66"));

        // 所有工具栏图标都在点击表里。
        for part in [
            ChatPart::Expand,
            ChatPart::Attach,
            ChatPart::Commands,
            ChatPart::History,
            ChatPart::QuickActions,
        ] {
            assert!(
                app.hits
                    .agents
                    .iter()
                    .any(|(_, t)| matches!(t, AgentTarget::Chat { part: p, .. } if *p == part)),
                "dark={dark} missing {part:?}"
            );
        }

        // 局部重画不重复登记工具栏命中矩形。
        app.request_redraw();
        app.paint_now();
        let hits = app.hits.agents.len();
        app.frame.dirty = false;
        app.spin_for_test();
        app.paint_now();
        assert_eq!(app.hits.agents.len(), hits, "dark={dark}");
    }
}

#[test]
fn chat_composer_attachments_drop_and_send_without_text() {
    use crate::app::workspace::file_drop::DropZone;

    const PNG_2X2: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72,
        0xb6, 0x0d, 0x24, 0x00, 0x00, 0x00, 0x11, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x84, 0x41, 0x08, 0x0c, 0x01, 0x45, 0xcc, 0x07, 0xf9, 0xca, 0x27,
        0x19, 0xcf, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    let dir = tempfile::tempdir().unwrap();
    let img_path = dir.path().join("shot.png");
    let doc_path = dir.path().join("notes.rs");
    std::fs::write(&img_path, PNG_2X2).unwrap();
    std::fs::write(&doc_path, "fn main() {}\n").unwrap();

    let mut app = chat_app(false, dir.path());
    let list = app.shown_chat_view().unwrap().list;
    let drop_at = (list.x + list.w / 2.0, list.y + list.h / 2.0);
    assert!(matches!(
        app.drop_zone(drop_at.0, drop_at.1),
        DropZone::AgentChat(ref addr) if addr == "t66"
    ));

    // 拖入图片和普通文件：图片解码出缩略图。
    app.drop_file_at(&img_path, drop_at.0, drop_at.1);
    app.drop_file_at(&doc_path, drop_at.0, drop_at.1);
    paint(&mut app);
    shoot_if_asked(&mut app, "agents-chat-attachments");
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.attachments.len(), 2);
    assert!(view.attachments[0].is_image);
    assert!(view.attachments[0].thumb.is_some());
    assert!(!view.attachments[1].is_image);

    // 移除第二个附件后只剩图片；即使文字为空，发送按钮依然可用（而非停止按钮）。
    press_chat_part(&mut app, |p| *p == ChatPart::RemoveAttachment(1));
    assert_eq!(app.shown_chat_view().unwrap().attachments.len(), 1);
    assert!(app.hits.agents.iter().any(|(_, t)| matches!(
        t,
        AgentTarget::Chat {
            part: ChatPart::Send,
            ..
        }
    )));

    // 没有连接时发送失败，附件应原样回到输入框里不丢失。
    app.submit_chat();
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.attachments.len(), 1);
    assert!(view.note.is_some());
}

#[test]
fn chat_composer_slash_mention_history_and_expand() {
    use winit::keyboard::{Key, NamedKey};

    let dir = tempfile::tempdir().unwrap();
    let ws = sample_folder("chat-mention-ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::write(ws.join("src/main.rs"), "fn main() {}\n").unwrap();

    let mut app = chat_app(false, dir.path());
    app.open_folder_now(&ws);
    app.overlays.picker.index = winc_editor::FileIndex::collect_now(&ws);
    let doc = app.editor.documents.iter().find(|d| d.terminal).unwrap().id;
    let idx = app.editor.index_of(doc).unwrap();
    app.activate_tab(idx);
    app.set_agent_chat("t66", true);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    app.settle_focus();
    paint(&mut app);

    // 展开按钮增加输入框高度。
    let before_h = app.shown_chat_view().unwrap().composer_rect.h;
    press_chat_part(&mut app, |p| *p == ChatPart::Expand);
    let expanded_h = app.shown_chat_view().unwrap().composer_rect.h;
    assert!(expanded_h > before_h + 30.0, "{before_h} -> {expanded_h}");
    press_chat_part(&mut app, |p| *p == ChatPart::Expand);

    // 输入 `/` 触发斜杠命令浮窗，Tab 填入，Escape 关闭。
    app.edit_field(|f| f.insert("/co"));
    paint(&mut app);
    shoot_if_asked(&mut app, "agents-chat-popup");
    let popup = &app.shown_chat_view().unwrap().popup;
    assert!(popup.is_open());
    assert!(popup.items.iter().any(|i| i.label == "/compact"));
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "/compact ");

    // 输入 `@main` 触发工作区文件补全并插入 `@src/main.rs `。
    app.edit_field(|f| {
        f.set_text("");
        f.insert("@main")
    });
    paint(&mut app);
    let popup = &app.shown_chat_view().unwrap().popup;
    assert!(popup.is_open());
    assert!(popup.items.iter().any(|i| i.label == "main.rs"));
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "@src/main.rs ");

    // 补全显示后草稿被其他操作替换，原来的字节位置可能落在汉字中间。
    app.edit_field(|f| f.insert("@m"));
    assert!(app.shown_chat_view().unwrap().popup.is_open());
    app.shown_chat_view_mut()
        .unwrap()
        .field
        .set_text("中文\n@m");
    app.chat_key(&Key::Named(NamedKey::Tab), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "中文\n@m");

    // 历史消息浮窗：点击外部应关闭，重新打开后点击条目填入。
    app.edit_field(|f| {
        f.set_text("");
        true
    });
    press_chat_part(&mut app, |p| *p == ChatPart::History);
    assert!(app.shown_chat_view().unwrap().picker.is_some());
    let list = app.shown_chat_view().unwrap().list;
    click(&mut app, (list.x + list.w / 2.0, list.y + 40.0));
    paint(&mut app);
    assert!(!app.shown_chat_view().unwrap().popup.is_open());

    press_chat_part(&mut app, |p| *p == ChatPart::History);
    assert!(app.shown_chat_view().unwrap().picker.is_some());
    press_chat_part(&mut app, |p| *p == ChatPart::PickerRow(0));
    assert!(!app.shown_chat_view().unwrap().field.text().is_empty());

    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn chat_thinking_blocks_and_compacted_pill_render_and_fold() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let lines = [
        r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"第一行思考\n第二行思考\n第三行思考"},{"type":"text","text":"最终答复"}]}}"#,
        r#"{"type":"system","subtype":"compact_boundary"}"#,
    ];
    write_claude_session(dir.path(), 4242, &lines);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);
    let folded_h = app.shown_chat_view().unwrap().content_h;
    press_chat_part(&mut app, |p| matches!(p, ChatPart::Fold(_)));
    shoot_if_asked(&mut app, "agents-chat-thinking");
    let expanded_h = app.shown_chat_view().unwrap().content_h;
    assert!(expanded_h > folded_h + 30.0, "{folded_h} -> {expanded_h}");
}

#[test]
fn chat_rejects_a_restarted_terminal_and_ambiguous_session() {
    use crate::app::input::context_menu::MenuCommand;
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    let count = hub.borrow().sent_requests_for_test().len();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    app.edit_field(|f| f.insert("检查这个文件"));
    term.foreground.as_mut().unwrap().pid = Some(9999);
    hub.borrow_mut().replace_for_test(vec![term.clone()], 3);
    app.submit_chat();
    app.run_chat_menu_command("t66", MenuCommand::ChatCyclePermission);
    assert_eq!(hub.borrow().sent_requests_for_test().len(), count);
    term.foreground.as_mut().unwrap().pid = Some(4242);
    hub.borrow_mut().replace_for_test(vec![term], 4);
    app.shown_chat_view_mut().unwrap().phase = crate::app::agents::chat::Phase::Unsure;
    app.submit_chat();
    app.run_chat_menu_command("t66", MenuCommand::ChatCompact);
    assert_eq!(hub.borrow().sent_requests_for_test().len(), count);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "检查这个文件");
}

#[test]
fn chat_failed_controls_keep_confirmed_metadata_and_command_draft() {
    use winit::keyboard::{Key, NamedKey};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let view = app.shown_chat_view_mut().unwrap();
    view.meta.effort = Some("medium".to_owned());
    view.meta.model = Some("opus".to_owned());
    let hub = app.agents_hub();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    term.status.as_mut().unwrap().state = "idle".into();
    hub.borrow_mut().replace_for_test(vec![term], 3);
    app.press_chat("t66", ChatPart::EffortMenu);
    app.press_chat("t66", ChatPart::PickerRow(3));
    app.press_chat("t66", ChatPart::ModelMenu);
    app.press_chat("t66", ChatPart::PickerRow(0));
    let view = app.shown_chat_view().unwrap();
    assert!(view.note.is_some());
    assert_eq!(view.meta.effort.as_deref(), Some("medium"));
    assert_eq!(view.meta.model.as_deref(), Some("opus"));
    app.edit_field(|f| f.insert("/compact"));
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "/compact ");
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(
        app.shown_chat_view().unwrap().field.text().trim(),
        "/compact"
    );
}

#[test]
fn chat_waits_for_image_save_and_all_attachments_can_be_removed() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    let count = hub.borrow().sent_requests_for_test().len();
    app.edit_field(|f| f.insert("看图"));
    app.shown_chat_view_mut().unwrap().saving_images = 1;
    app.submit_chat();
    assert_eq!(hub.borrow().sent_requests_for_test().len(), count);
    app.chat_image_saved("t66", Ok((dir.path().join("shot.png"), None)));
    assert_eq!(app.shown_chat_view().unwrap().saving_images, 0);
    app.attach_chat_paths(
        "t66",
        (1..12)
            .map(|n| dir.path().join(format!("long-file-name-{n:02}.rs")))
            .collect(),
    );
    paint(&mut app);
    for _ in 0..12 {
        let start = app.shown_chat_view().unwrap().attachment_start;
        let forward = |p: &ChatPart| matches!(p, ChatPart::ShowAttachment(i) if *i > start);
        let next =
            app.hits.agents.iter().any(
                |(_, target)| matches!(target, AgentTarget::Chat { part, .. } if forward(part)),
            );
        if !next {
            break;
        }
        press_chat_part(&mut app, forward);
    }
    press_chat_part(&mut app, |p| *p == ChatPart::RemoveAttachment(11));
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.attachments.len(), 11);
    assert_eq!(view.field.text(), "看图");
}

#[test]
fn chat_selection_quote_reply_cards_and_jump_back() {
    use crate::app::agents::chat::cite::{ChatSelection, CiteRole, SelectMode};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let lines = [
        r#"{"type":"user","message":{"content":"请检查这个方案"}}"#,
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"建议先拆分引用模块，再做回退作业。"}]}}"#,
        r#"{"type":"user","message":{"content":"> 先拆分引用模块\n\n好的，按这个顺序做"}}"#,
    ];
    write_claude_session(dir.path(), 4242, &lines);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);

    // 1. 用户气泡拆分出可点击的引用卡片，点击能回跳并触发闪烁高亮。
    assert!(app.hits.agents.iter().any(|(_, t)| matches!(
        t,
        AgentTarget::Chat {
            part: ChatPart::JumpCite(2, 0),
            ..
        }
    )));
    press_chat_part(&mut app, |p| *p == ChatPart::JumpCite(2, 0));
    let target_key = std::sync::Arc::as_ptr(&app.shown_chat_view().unwrap().rows[1].item) as usize;
    let flash = app
        .shown_chat_view()
        .unwrap()
        .cite_flash
        .as_ref()
        .expect("jump cite should trigger highlight flash");
    assert_eq!(flash.row_key, target_key);

    // 2. 在助手回复上选中一段文字，浮动条出现「引用回复」，点击后挂到输入框上方。
    let plain_range = {
        let view = app.shown_chat_view().unwrap();
        let layout = view.layouts.get(&target_key).unwrap();
        let start = layout.plain_text().find("回退作业").unwrap();
        start..start + "回退作业".len()
    };
    app.shown_chat_view_mut().unwrap().selection = Some(ChatSelection {
        row_key: target_key,
        row_index: 1,
        role: CiteRole::Assistant,
        anchor: plain_range.start,
        head: plain_range.end,
        mode: SelectMode::Char,
    });
    paint(&mut app);
    press_chat_part(&mut app, |p| *p == ChatPart::QuoteSelection);
    {
        let view = app.shown_chat_view().unwrap();
        assert!(view.selection.is_none());
        assert_eq!(view.cites.len(), 1);
        assert_eq!(view.cites[0].text, "回退作业");
    }

    // 3. 在引用卡片批注框中输入独立回复，同时点击另一条消息的「回复」挂载第二张卡片。
    app.edit_field(|f| f.insert("这部分重点看"));
    assert_eq!(
        app.shown_chat_view().unwrap().cites[0].note.text(),
        "这部分重点看"
    );
    press_chat_part(&mut app, |p| *p == ChatPart::Reply(2));
    paint(&mut app);
    {
        let view = app.shown_chat_view().unwrap();
        assert_eq!(view.cites.len(), 2);
        // 去掉了前导旧引用，避免嵌套套娃。
        assert_eq!(view.cites[1].text, "好的，按这个顺序做");
    }
    shoot_if_asked(&mut app, "agents-chat-cite-composer");
}

#[test]
fn chat_rewind_dialog_preview_mode_switch_and_escape() {
    use winc_agent::checkpoint::{Checkpoint, CheckpointDiff};
    use winc_agent::rewind::RewindMode;
    use winit::keyboard::{Key, NamedKey};

    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let lines = [
        r#"{"type":"user","uuid":"u1","timestamp":"2026-01-02T03:00:00Z","message":{"content":"第一步需求"}}"#,
        r#"{"type":"assistant","uuid":"a1","timestamp":"2026-01-02T03:00:10Z","message":{"content":[{"type":"text","text":"已完成第一步"}]}}"#,
        r#"{"type":"user","uuid":"u2","timestamp":"2026-01-02T03:01:00Z","message":{"content":"第二步需求"}}"#,
    ];
    write_claude_session(dir.path(), 4242, &lines);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    paint(&mut app);

    // 从用户气泡的「回退到这里」打开弹窗。
    press_chat_part(&mut app, |p| *p == ChatPart::OpenRewind(Some(0)));
    let seq = app.agents.chat.rewind_dialog.as_ref().unwrap().load_seq;
    assert_eq!(app.agents.chat.rewind_dialog.as_ref().unwrap().selected, 0);

    // 注入快照列表并触发 diff 预览。
    app.chat_rewind_loaded(
        "t66",
        seq,
        vec![Checkpoint {
            session: Some("aaaa-1111".into()),
            at_ms: 1_767_322_799_000,
            tree: "a".repeat(40),
        }],
    );
    let pseq = app.agents.chat.rewind_dialog.as_ref().unwrap().preview_seq;
    app.chat_rewind_preview(
        "t66",
        pseq,
        Ok(Some(CheckpointDiff {
            files: 2,
            insertions: 10,
            deletions: 3,
            paths: vec!["src/main.rs".into(), "src/lib.rs".into()],
        })),
    );
    paint(&mut app);
    let dialog = app.agents.chat.rewind_dialog.as_ref().unwrap();
    assert_eq!(dialog.mode, RewindMode::Both);
    assert!(dialog.points[0].checkpoint_tree.is_some());
    shoot_if_asked(&mut app, "agents-chat-rewind-dialog");

    // 切换恢复模式为「仅恢复对话」，再按 Escape 关闭。
    press_chat_part(&mut app, |p| {
        *p == ChatPart::RewindSelectMode(RewindMode::Conversation)
    });
    assert_eq!(
        app.agents.chat.rewind_dialog.as_ref().unwrap().mode,
        RewindMode::Conversation
    );
    app.chat_key(&Key::Named(NamedKey::Escape), false, false);
    assert!(app.agents.chat.rewind_dialog.is_none());
}

#[test]
fn chat_rewind_drops_stale_previews_and_other_sessions() {
    use winc_agent::checkpoint::{Checkpoint, CheckpointDiff};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    write_claude_session(
        dir.path(),
        4242,
        &[
            r#"{"type":"user","timestamp":"2026-01-02T03:00:00Z","message":{"content":"first"}}"#,
            r#"{"type":"user","message":{"content":"no timestamp"}}"#,
        ],
    );
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    app.open_chat_rewind("t66", Some(0));
    let seq = app.agents.chat.rewind_dialog.as_ref().unwrap().load_seq;
    app.chat_rewind_loaded(
        "t66",
        seq,
        vec![
            Checkpoint {
                session: Some("aaaa-1111".into()),
                at_ms: 1_767_322_798_000,
                tree: "a".repeat(40),
            },
            Checkpoint {
                session: Some("other".into()),
                at_ms: 1_767_322_799_000,
                tree: "b".repeat(40),
            },
        ],
    );
    let dialog = app.agents.chat.rewind_dialog.as_ref().unwrap();
    assert_eq!(dialog.points[0].checkpoint_tree, Some("a".repeat(40)));
    assert!(dialog.points[1].checkpoint_tree.is_none());
    let old = dialog.preview_seq;
    app.select_rewind_point(1);
    app.chat_rewind_preview("t66", old, Ok(Some(CheckpointDiff::default())));
    assert!(
        app.agents
            .chat
            .rewind_dialog
            .as_ref()
            .unwrap()
            .preview
            .is_none()
    );
    app.close_rewind_dialog();
    app.open_chat_rewind("t66", Some(1));
    app.chat_rewind_preview("t66", old, Err("stale".into()));
    assert!(
        app.agents
            .chat
            .rewind_dialog
            .as_ref()
            .unwrap()
            .preview_error
            .is_none()
    );
}

#[test]
fn chat_plain_text_survives_soft_wraps_and_resize() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let content = "中文 长路径 https://host/path/very-long-file.js ".repeat(15);
    let user = format!(r#"{{"type":"user","message":{{"content":"{content}"}}}}"#);
    let assistant = format!(
        r#"{{"type":"assistant","message":{{"content":[{{"type":"text","text":"{content}\n\n```js\n{content}\n```"}}]}}}}"#
    );
    // 另一个会话，避免把更长的测试内容误作已有会话的尾部追加。
    let other = tempfile::tempdir().unwrap();
    write_claude_session(other.path(), 4242, &[&user, &assistant]);
    let dir = other;
    app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
    let mut result = Vec::new();
    for size in [SIZE, (640., 600.)] {
        app.frame.renderer = Some(offscreen(&app, size, SCALE));
        app.relayout();
        paint(&mut app);
        let view = app.shown_chat_view().unwrap();
        let width = app.layout.editor.w - 32.;
        assert_eq!(view.composer_rect.x, app.layout.editor.x + 16.);
        assert_eq!(view.composer_rect.w, width);
        let layout =
            |i: usize| &view.layouts[&(std::sync::Arc::as_ptr(&view.rows[i].item) as usize)];
        // 气泡最多占一栏的 77%，两侧各留 16。
        assert!(layout(0).fits(width * 0.77 - 32., app.fonts.ui));
        assert_eq!(layout(1).codes[0].0.w, width);
        let texts: Vec<String> = view
            .rows
            .iter()
            .map(|r| {
                view.layouts[&(std::sync::Arc::as_ptr(&r.item) as usize)]
                    .plain_text()
                    .to_owned()
            })
            .collect();
        assert_eq!(texts[0], content.trim());
        assert!(texts[1].contains(content.trim()));
        result.push(texts);
    }
    assert_eq!(result[0], result[1]);
}

#[test]
fn chat_edit_resend_enters_banner_and_cancel_restores_draft() {
    use winit::keyboard::{Key, NamedKey};

    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    // 把 t66 置为 idle，允许进入编辑重发模式。
    let mut term = app
        .agents_hub()
        .borrow()
        .registry()
        .get("t66")
        .unwrap()
        .clone();
    term.status.as_mut().unwrap().state = "idle".into();
    app.agents_hub()
        .borrow_mut()
        .replace_for_test(vec![term], 3);
    app.edit_field(|f| f.insert("未发出的草稿"));
    app.scroll_chat(false, -100_000.0);
    paint(&mut app);

    press_chat_part(&mut app, |p| *p == ChatPart::EditResend(0));
    {
        let view = app.shown_chat_view().unwrap();
        assert!(view.editing_rewind.is_some());
        assert_ne!(view.field.text(), "未发出的草稿");
    }
    paint(&mut app);
    shoot_if_asked(&mut app, "agents-chat-edit-banner");

    app.chat_key(&Key::Named(NamedKey::Escape), false, false);
    let view = app.shown_chat_view().unwrap();
    assert!(view.editing_rewind.is_none());
    assert_eq!(view.field.text(), "未发出的草稿");
}

#[test]
fn codex_toolbar_picker_keeps_draft_and_routes_commands() {
    use winc_agent::{RpcRequest, transcript::catalog::Model};
    use winit::keyboard::{Key, NamedKey};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let hub = app.agents_hub();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    term.status.as_mut().unwrap().state = "idle".into();
    term.status.as_mut().unwrap().app = Some("codex".into());
    hub.borrow_mut().replace_for_test(vec![term], 3);
    hub.borrow_mut().simulate_replies = true;
    let models: Vec<_> = (0..72)
        .map(|i| Model {
            id: format!("test-{i}"),
            label: format!("Example Model {i}"),
            description: format!(
                "Model for long coding tasks and tool calls in the current workspace. {i}"
            ),
            efforts: vec!["low".into(), "high".into()],
            default_effort: None,
        })
        .collect();
    app.use_test_catalog(models);
    app.edit_field(|f| f.insert("保留草稿"));
    paint(&mut app);
    let press = |app: &mut App, part| press_chat_part(app, |p| *p == part);
    press(&mut app, ChatPart::ModelMenu);
    let picker = app.shown_chat_view().unwrap().picker.as_ref().unwrap();
    assert_eq!(picker.matches.len(), 72);
    let card = picker.bounds;
    app.on_mouse_move(card.x + 60., card.y + 60.);
    app.scroll_chat(false, 150.);
    paint(&mut app);
    assert!(
        app.shown_chat_view()
            .unwrap()
            .picker
            .as_ref()
            .unwrap()
            .scroll
            > 0.
    );
    app.edit_field(|f| f.insert("TEST-71"));
    paint(&mut app);
    assert_eq!(
        app.shown_chat_view()
            .unwrap()
            .picker
            .as_ref()
            .unwrap()
            .matches,
        [71]
    );
    press(&mut app, ChatPart::PickerRow(71));
    let sent = |cmd: &str| {
        assert!(
            matches!(hub.borrow().sent_requests_for_test().last(),Some(RpcRequest::Send{terminal,text}) if terminal == "t66" && text==cmd),
            "{cmd}"
        )
    };
    sent("/model test-71");
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "保留草稿");
    press(&mut app, ChatPart::EffortMenu);
    assert_eq!(
        app.shown_chat_view()
            .unwrap()
            .picker
            .as_ref()
            .unwrap()
            .rows
            .len(),
        2
    );
    app.chat_key(&Key::Named(NamedKey::ArrowUp), false, false);
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    sent("/model test-71 --reasoning=high");
    paint(&mut app);
    press(&mut app, ChatPart::ModelMenu);
    press(&mut app, ChatPart::Compact);
    sent("/compact");
    press(&mut app, ChatPart::ModelMenu);
    press(&mut app, ChatPart::MoreModels);
    sent("/model");
    assert!(app.shown_chat().is_none());
    app.toggle_agent_chat();
    paint(&mut app);
    press(&mut app, ChatPart::ContextMenu);
    sent("/compact");
    for part in [ChatPart::History, ChatPart::Commands] {
        press(&mut app, part);
        app.edit_field(|f| f.insert("no-results-here"));
        app.chat_key(&Key::Named(NamedKey::Enter), false, false);
        assert!(app.shown_chat_view().unwrap().picker.is_some());
        app.chat_key(&Key::Named(NamedKey::Escape), false, false);
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "保留草稿");
        paint(&mut app);
    }
    press(&mut app, ChatPart::PermissionMenu);
    sent("/permissions");
}

#[test]
#[ignore = "使用开发机上的 Codex 目录检查模型菜单"]
fn shoot_local_codex_picker() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let hub = app.agents_hub();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    term.status.as_mut().unwrap().state = "idle".into();
    term.status.as_mut().unwrap().app = Some("codex".into());
    hub.borrow_mut().replace_for_test(vec![term], 3);
    let models = winc_agent::transcript::catalog::codex_models(None, None, None);
    eprintln!("{} visible models", models.len());
    assert!(!models.is_empty());
    app.use_test_catalog(models);
    paint(&mut app);
    for (part, name) in [
        (ChatPart::ModelMenu, "picker"),
        (ChatPart::EffortMenu, "effort"),
        (ChatPart::History, "history"),
        (ChatPart::Commands, "commands"),
    ] {
        press_chat_part(&mut app, |p| *p == part);
        shoot_if_asked(&mut app, &format!("local-codex-{name}"));
    }
}

#[test]
fn chat_suggestion_right_click_edits_without_sending() {
    use winit::event::MouseButton;
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    term.status.as_mut().unwrap().state = "idle".into();
    hub.borrow_mut().replace_for_test(vec![term], 3);
    paint(&mut app);
    let before = hub.borrow().sent_requests_for_test().len();
    let prompt = app.chat_suggestions("t66")[0].prompt.clone();
    let (x, y) = hit_center(&app, |t| {
        matches!(
            t,
            AgentTarget::Chat {
                part: ChatPart::Suggestion(0),
                ..
            }
        )
    });
    app.on_mouse_move(x, y);
    app.on_mouse_down(MouseButton::Right);
    app.on_mouse_up(MouseButton::Right);
    paint(&mut app);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), prompt);
    assert_eq!(hub.borrow().sent_requests_for_test().len(), before);
    assert!(app.overlays.context_menu.is_none());
}

#[test]
fn chat_message_context_actions_and_attachment_preview() {
    use crate::app::input::context_menu::{MenuCommand, MenuEntry, MenuTarget};
    use winit::event::MouseButton;
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    write_claude_session(dir.path(), 4242, &[CHAT[0], CHAT[7]]);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    paint(&mut app);
    for index in [1, 0] {
        let row = *app
            .shown_chat_view()
            .unwrap()
            .painted_rows
            .iter()
            .find(|p| p.index == index)
            .unwrap();
        app.on_mouse_move(row.origin.0 + 6., row.origin.1 + 8.);
        app.on_mouse_down(MouseButton::Right);
        app.on_mouse_up(MouseButton::Right);
        paint(&mut app);
        let menu = app
            .overlays
            .context_menu
            .as_ref()
            .expect("message context menu");
        assert!(matches!(menu.target, MenuTarget::ChatMessage(_,key) if key==row.row_key));
        assert_eq!(
            menu.entries
                .iter()
                .any(|e| matches!(e, MenuEntry::Item(MenuCommand::ChatEdit, true))),
            index == 0
        );
        shoot_if_asked(
            &mut app,
            if index == 0 {
                "chat-message-user"
            } else {
                "chat-message-assistant"
            },
        );
        app.run_menu_command(MenuCommand::ChatReply);
        paint(&mut app);
    }
    assert_eq!(app.shown_chat_view().unwrap().cites.len(), 2);
    let path = dir.path().canonicalize().unwrap().join("example.txt");
    std::fs::write(&path, "example").unwrap();
    app.shown_chat_view_mut()
        .unwrap()
        .field
        .set_text("我的草稿");
    app.attach_chat_paths("t66", vec![path.clone()]);
    paint(&mut app);
    press_chat_part(&mut app, |p| *p == ChatPart::OpenAttachment(0));
    assert_eq!(app.agents.chat.views["t66"].field.text(), "我的草稿");
    assert!(
        app.editor
            .documents
            .iter()
            .any(|d| d.path.as_deref() == Some(path.as_path()))
    );
    assert_eq!(app.agents.chat.views["t66"].attachments.len(), 1);
}

#[test]
fn chat_loads_earlier_messages_and_preserves_scroll_position() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    std::fs::write(dir.path().join("projects/-repo/aaaa-1111.jsonl"), "").unwrap();
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    write_claude_session(dir.path(), 4242, &vec![CHAT[0]; 605]);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    paint(&mut app);
    let view = app.shown_chat_view_mut().unwrap();
    assert!(view.truncated);
    assert_eq!(view.rows.len(), 600);
    view.scroll_to(0.);
    paint(&mut app);
    let first = app.shown_chat_view().unwrap().painted_rows[0];
    press_chat_part(&mut app, |p| *p == ChatPart::Earlier);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    assert!(!view.truncated);
    assert_eq!(view.rows.len(), 605);
    let old = view
        .painted_rows
        .iter()
        .find(|p| p.row_key == first.row_key)
        .unwrap();
    assert!((old.origin.1 - first.origin.1).abs() < 2.);
}

fn permission_fixture(dir: &std::path::Path, blocked: bool) -> App {
    let mut app = chat_app(true, dir);
    let hub = app.agents_hub();
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    let status = term.status.as_mut().unwrap();
    status.app = Some("codex".into());
    status.state = if blocked { "blocked" } else { "idle" }.into();
    status.kind = blocked.then_some(winc_agent::Kind::Permission);
    hub.borrow_mut().replace_for_test(vec![term], 4);
    hub.borrow_mut().simulate_replies = true;
    app.use_test_catalog(vec![winc_agent::transcript::catalog::Model {
        id: "gpt-6.3-astra".into(),
        label: "GPT-6.3-Astra".into(),
        description: String::new(),
        efforts: vec![],
        default_effort: None,
    }]);
    app.edit_field(|f| f.insert("保留这条草稿"));
    paint(&mut app);
    app
}

const APPROVAL_SCREEN: &str = "Would you like to run the following command?\nEnvironment: local\nReason: Test approval UI with pwd?\n$ pwd\n› 1. Yes, proceed (y)\n  2. Yes, and don't ask again for commands that start with `pwd` (p)\n  3. No, and tell Codex what to do differently (esc)\nPress enter to confirm or esc to cancel";
const MODE_SCREEN: &str = "Update Model Permissions\n› 1. Ask for approval (current)  Read and edit workspace files\n  2. Approve for me              Only ask for actions detected as potentially unsafe\n  3. Full Access                 Use with caution\n  4. Read Only                   Read workspace files\nenter select · esc back";

#[test]
fn codex_permission_popup_checks_cursor_before_submit() {
    use winc_agent::RpcRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), false);
    let hub = app.agents_hub();
    let last = || {
        hub.borrow()
            .sent_requests_for_test()
            .last()
            .unwrap()
            .clone()
    };
    let press = |app: &mut App, part| press_chat_part(app, |p| *p == part);
    press(&mut app, ChatPart::PermissionMenu);
    assert!(matches!(last(),RpcRequest::Send{text,..} if text=="/permissions"));
    app.permission_reply_for_test(None);
    assert!(matches!(last(), RpcRequest::Read { lines: Some(0), .. }));
    app.permission_reply_for_test(Some(MODE_SCREEN));
    paint(&mut app);
    shoot_if_asked(&mut app, "codex-permissions");
    press(&mut app, ChatPart::PermissionOption(3));
    press(&mut app, ChatPart::PermissionSubmit);
    assert!(matches!(last(), RpcRequest::Read { .. }));
    app.permission_reply_for_test(Some(MODE_SCREEN));
    assert!(matches!(last(),RpcRequest::Keys{keys,..} if keys==["down","down","down"]));
    app.permission_reply_for_test(None);
    assert!(matches!(last(), RpcRequest::Read { .. }));
    app.permission_reply_for_test(Some(
        &MODE_SCREEN.replace("› 1.", "  1.").replace("  4.", "› 4."),
    ));
    assert!(matches!(last(),RpcRequest::Keys{keys,..} if keys==["enter"]));
    app.permission_reply_for_test(None);
    app.permission_reply_for_test(Some(
        "Permission selection requested: Read Only\n? for shortcuts",
    ));
    let view = app.shown_chat_view().unwrap();
    assert!(view.permissions.dialog.is_none());
    assert_eq!(view.permissions.current, Some("read-only"));
    assert_eq!(view.field.text(), "保留这条草稿");
}

#[test]
fn codex_permission_prompt_rejects_changed_command_and_supports_cancel() {
    use winc_agent::RpcRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), true);
    let hub = app.agents_hub();
    let last = || {
        hub.borrow()
            .sent_requests_for_test()
            .last()
            .unwrap()
            .clone()
    };
    let press = |app: &mut App, part| press_chat_part(app, |p| *p == part);
    app.permission_tick_for_test();
    assert!(matches!(last(), RpcRequest::Read { .. }));
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    paint(&mut app);
    shoot_if_asked(&mut app, "codex-approval");
    press(&mut app, ChatPart::PermissionOption(0));
    press(&mut app, ChatPart::PermissionSubmit);
    app.permission_reply_for_test(Some(&APPROVAL_SCREEN.replace("pwd", "ls")));
    assert!(matches!(last(), RpcRequest::Read { .. }));
    paint(&mut app);
    press(&mut app, ChatPart::PermissionRetry);
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    paint(&mut app);
    press(&mut app, ChatPart::PermissionCancel);
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    assert!(matches!(last(),RpcRequest::Keys{keys,..} if keys==["esc"]));
    app.permission_reply_for_test(None);
    assert!(app.shown_chat_view().unwrap().permissions.dialog.is_none());
}

#[test]
fn chat_tasks_follow_transcript_and_keep_visibility_per_chat() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let mut lines = CHAT.to_vec();
    lines.push(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"TodoWrite","id":"t1","input":{"todos":[{"content":"定位启动卡顿的来源","status":"completed"},{"content":"把配置文件读取移到后台线程","status":"in_progress"},{"content":"验证启动时间和窗口切换","status":"pending"}]}}]}}"#);
    write_claude_session(dir.path(), 4242, &lines);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.tasks.rows.len(), 3);
    assert_eq!(view.tasks.bounds.x, view.composer_rect.x);
    assert_eq!(view.tasks.bounds.w, app.layout.editor.w - 32.);
    let h = view.tasks.bounds.h;
    shoot_if_asked(&mut app, "agent-tasks");
    press_chat_part(&mut app, |p| *p == ChatPart::FoldTasks);
    assert!(app.shown_chat_view().unwrap().tasks.bounds.h < h);
    press_chat_part(&mut app, |p| *p == ChatPart::HideTasks);
    assert!(app.shown_chat_view().unwrap().tasks.hidden);
    lines.push(r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"TodoWrite","id":"t2","input":{"todos":[{"content":"验证完成","status":"completed"}]}}]}}"#);
    write_claude_session(dir.path(), 4242, &lines);
    app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
    paint(&mut app);
    assert!(app.shown_chat_view().unwrap().tasks.hidden);
    press_chat_part(&mut app, |p| *p == ChatPart::ToggleTasks);
    let tasks = &app.shown_chat_view().unwrap().tasks;
    assert!(!tasks.hidden && !tasks.folded);
    assert_eq!(
        tasks.rows[0].status,
        winc_agent::transcript::TaskStatus::Done
    );
}

#[test]
fn codex_permission_allow_once_and_deny_require_one_confirmed_submit() {
    use winc_agent::RpcRequest;
    for choice in [0, 2] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = permission_fixture(dir.path(), true);
        let hub = app.agents_hub();
        app.permission_tick_for_test();
        app.permission_reply_for_test(Some(APPROVAL_SCREEN));
        paint(&mut app);
        press_chat_part(&mut app, |p| *p == ChatPart::PermissionOption(choice));
        press_chat_part(&mut app, |p| *p == ChatPart::PermissionSubmit);
        app.press_chat("t66", ChatPart::PermissionSubmit);
        app.submit_chat();
        assert_eq!(hub.borrow().sent_requests_for_test().len(), 2);
        app.permission_reply_for_test(Some(APPROVAL_SCREEN));
        if choice == 2 {
            let moved = APPROVAL_SCREEN
                .replace("› 1.", "  1.")
                .replace("  3.", "› 3.");
            assert!(matches!(hub.borrow().sent_requests_for_test().last(),
                Some(RpcRequest::Keys { keys, .. }) if keys == &["down", "down"]));
            app.permission_reply_for_test(None);
            app.permission_reply_for_test(Some(&moved));
        }
        assert!(matches!(hub.borrow().sent_requests_for_test().last(),
            Some(RpcRequest::Keys { keys, .. }) if keys == &["enter"]));
        app.permission_reply_for_test(None);
        let view = app.shown_chat_view().unwrap();
        assert!(view.permissions.dialog.is_none());
        assert_eq!(view.field.text(), "保留这条草稿");
    }
}

#[test]
fn codex_permission_replaced_request_never_receives_old_answer() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), true);
    let hub = app.agents_hub();
    app.permission_tick_for_test();
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    app.press_chat("t66", ChatPart::PermissionClose);
    app.permission_tick_for_test();
    assert!(app.shown_chat_view().unwrap().permissions.dialog.is_none());
    app.press_chat("t66", ChatPart::ReviewPrompt);
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    app.press_chat("t66", ChatPart::PermissionOption(0));
    app.press_chat("t66", ChatPart::PermissionSubmit);
    let mut term = hub.borrow().registry().get("t66").unwrap().clone();
    term.status_ms = Some(term.status_ms.unwrap_or_default() + 1);
    hub.borrow_mut().replace_for_test(vec![term], 5);
    app.permission_reply_for_test(Some(APPROVAL_SCREEN));
    assert!(
        hub.borrow()
            .sent_requests_for_test()
            .iter()
            .all(|r| matches!(r, winc_agent::RpcRequest::Read { .. }))
    );
}

#[test]
fn codex_permission_close_during_load_only_escapes_verified_menu() {
    use winc_agent::RpcRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), false);
    app.press_chat("t66", ChatPart::PermissionMenu);
    app.press_chat("t66", ChatPart::PermissionClose);
    app.permission_reply_for_test(None);
    app.permission_reply_for_test(Some(MODE_SCREEN));
    app.permission_reply_for_test(Some(MODE_SCREEN));
    let hub = app.agents_hub();
    assert!(matches!(hub.borrow().sent_requests_for_test().last(),
        Some(RpcRequest::Keys { keys, .. }) if keys == &["esc"]));
    app.permission_reply_for_test(None);
    assert!(app.shown_chat_view().unwrap().permissions.dialog.is_none());
}

#[test]
fn chat_tasks_reveal_current_step_and_scroll_separately_in_narrow_pane() {
    use winc_agent::transcript::{Task, TaskStatus};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    app.frame.renderer = Some(offscreen(&app, (640., 600.), SCALE));
    app.relayout();
    let tasks = &mut app.shown_chat_view_mut().unwrap().tasks;
    tasks.rows = (0..18)
        .map(|i| Task {
            id: i.to_string(),
            title: format!("第 {} 步，检查文件是否已同步", i + 1),
            status: if i < 15 {
                TaskStatus::Done
            } else if i == 15 {
                TaskStatus::Active
            } else {
                TaskStatus::Pending
            },
        })
        .collect();
    tasks.reveal = true;
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    let bounds = view.tasks.bounds;
    assert_eq!(bounds.w, app.layout.editor.w - 32.);
    assert!(view.tasks.scroll > 0.);
    let previous = view.scroll;
    shoot_if_asked(&mut app, "agent-tasks-narrow");
    app.on_mouse_move(bounds.x + 80., bounds.y + 56.);
    app.scroll_chat(false, -1000.);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.tasks.scroll, 0.);
    assert_eq!(view.scroll, previous);
    press_chat_part(&mut app, |p| *p == ChatPart::FoldTasks);
    press_chat_part(&mut app, |p| *p == ChatPart::FoldTasks);
    assert!(app.shown_chat_view().unwrap().tasks.scroll > 0.);
}

#[test]
fn chat_find_steps_through_rendered_text_and_preserves_draft() {
    use winit::keyboard::{Key, NamedKey};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    app.edit_field(|f| f.insert("草稿"));
    assert!(app.chat_navigation(&Key::Character("f".into()), "f", true));
    app.edit_field(|f| f.insert("CONFIG"));
    paint(&mut app);
    let find = app.shown_chat_view().unwrap().find.as_ref().unwrap();
    // 正文两处，Rust 代码块三处，工具参数不参与查找。
    assert_eq!(find.hits.len(), 5);
    assert_eq!(find.index, 4);
    app.chat_key(&Key::Named(NamedKey::Enter), false, true);
    paint(&mut app);
    assert_eq!(
        app.shown_chat_view().unwrap().find.as_ref().unwrap().index,
        3
    );
    app.chat_key(&Key::Named(NamedKey::Escape), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "草稿");
    assert!(app.shown_chat_view().unwrap().find.is_none());
}

#[test]
fn chat_expanded_enter_and_slash_never_submit_on_completion() {
    use winit::keyboard::{Key, NamedKey};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    let n = hub.borrow().sent_requests_for_test().len();
    app.edit_field(|f| f.insert("/cle"));
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "/clear ");
    app.press_chat("t66", ChatPart::Expand);
    app.chat_key(&Key::Named(NamedKey::Enter), false, false);
    assert_eq!(app.shown_chat_view().unwrap().field.text(), "/clear \n");
    app.chat_key(&Key::Named(NamedKey::Escape), false, false);
    assert!(!app.shown_chat_view().unwrap().expanded);
    assert_eq!(hub.borrow().sent_requests_for_test().len(), n);
}

#[test]
fn chat_each_cli_routes_its_model_and_reasoning_commands() {
    use winc_agent::{RpcRequest, transcript::catalog::Model};
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    hub.borrow_mut().simulate_replies = true;
    for (name, model, level) in [
        ("claude", "/model second", "/effort low"),
        ("codex", "/model second", "/model second --reasoning=low"),
        ("pi", "/model second", "/thinking low"),
        ("omp", "/switch second", "/effort low"),
        ("agy", "/model second-high", "/effort low"),
        ("grok", "/model second", "/effort low"),
        ("opencode", "", ""),
    ] {
        let mut term = mk_term("t66", None, "/repo", "idle", 100, true);
        term.status.as_mut().unwrap().app = Some(name.into());
        hub.borrow_mut().replace_for_test(vec![term], 4);
        app.shown_chat_view_mut().unwrap().catalog = Default::default();
        app.use_test_catalog(
            ["first", "second"]
                .into_iter()
                .map(|id| Model {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    description: String::new(),
                    efforts: vec!["low".into(), "high".into()],
                    default_effort: Some("high".into()),
                })
                .collect(),
        );
        app.press_chat("t66", ChatPart::ModelMenu);
        if name == "opencode" {
            assert!(app.shown_chat_view().unwrap().picker.is_none());
            app.press_chat("t66", ChatPart::EffortMenu);
            assert!(app.shown_chat_view().unwrap().picker.is_none());
            continue;
        }
        for (index, cmd) in [(1, model), (0, level)] {
            if index == 0 {
                app.press_chat("t66", ChatPart::EffortMenu);
            }
            app.press_chat("t66", ChatPart::PickerRow(index));
            assert!(
                matches!(hub.borrow().sent_requests_for_test().last(),Some(RpcRequest::Send{text,..}) if text==cmd),
                "{name} {cmd}"
            );
        }
    }
}

#[test]
fn chat_goal_and_loop_prepare_the_draft_without_sending() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    let hub = app.agents_hub();
    let n = hub.borrow().sent_requests_for_test().len();
    for name in ["/goal", "/loop 10m", "/loop 30m", "/loop 1h"] {
        app.shown_chat_view_mut()
            .unwrap()
            .field
            .set_text("检查\n测试结果");
        app.press_chat("t66", ChatPart::Commands);
        let picker = app.shown_chat_view().unwrap().picker.as_ref().unwrap();
        let index = picker
            .rows
            .iter()
            .position(|row| row.title == name)
            .unwrap();
        app.press_chat("t66", ChatPart::PickerRow(index));
        assert_eq!(
            app.shown_chat_view().unwrap().field.text(),
            format!("{name} 检查 测试结果")
        );
    }
    assert_eq!(hub.borrow().sent_requests_for_test().len(), n);
}

const MULTI_SCREEN: &str = "Which items should be updated?\n❯ 1. [ ] Links\n  2. [ ] Tables\n  3. [ ] Alerts\nSpace to toggle · Enter to submit · Esc to cancel";

#[test]
fn chat_multiselect_popup_toggles_with_space_and_verifies_before_submit() {
    use winc_agent::RpcRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), true);
    let hub = app.agents_hub();
    let last = || {
        hub.borrow()
            .sent_requests_for_test()
            .last()
            .unwrap()
            .clone()
    };
    let press = |app: &mut App, part| press_chat_part(app, |p| *p == part);

    app.permission_tick_for_test();
    assert!(matches!(last(), RpcRequest::Read { .. }));
    app.permission_reply_for_test(Some(MULTI_SCREEN));
    paint(&mut app);

    // 勾选第 0 项（当前光标所在）和第 2 项。
    press(&mut app, ChatPart::PermissionOption(0));
    press(&mut app, ChatPart::PermissionOption(2));
    press(&mut app, ChatPart::PermissionSubmit);

    // 先重读确认问题，再对第 0 项发 space。
    assert!(matches!(last(), RpcRequest::Read { .. }));
    app.permission_reply_for_test(Some(MULTI_SCREEN));
    assert!(matches!(last(), RpcRequest::Keys { keys, .. } if keys == ["space"]));
    app.permission_reply_for_test(None);
    assert!(matches!(last(), RpcRequest::Read { .. }));

    // 第 0 项确认已勾选后，移动到第 2 项。
    let step1 = MULTI_SCREEN.replace("1. [ ] Links", "1. [x] Links");
    app.permission_reply_for_test(Some(&step1));
    assert!(matches!(last(), RpcRequest::Keys { keys, .. } if keys == ["down", "down"]));
    app.permission_reply_for_test(None);
    assert!(matches!(last(), RpcRequest::Read { .. }));

    // 确认光标已到第 2 项，发 space。
    let step2 = step1.replace("❯ 1.", "  1.").replace("  3.", "❯ 3.");
    app.permission_reply_for_test(Some(&step2));
    assert!(matches!(last(), RpcRequest::Keys { keys, .. } if keys == ["space"]));
    app.permission_reply_for_test(None);
    assert!(matches!(last(), RpcRequest::Read { .. }));

    // 两项均已确认勾选后，才发 enter 提交。
    let step3 = step2.replace("3. [ ] Alerts", "3. [x] Alerts");
    app.permission_reply_for_test(Some(&step3));
    assert!(matches!(last(), RpcRequest::Keys { keys, .. } if keys == ["enter"]));
    app.permission_reply_for_test(None);
    assert!(app.shown_chat_view().unwrap().permissions.dialog.is_none());
}

#[test]
fn chat_multiselect_popup_aborts_if_space_does_not_toggle() {
    use winc_agent::RpcRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut app = permission_fixture(dir.path(), true);
    let hub = app.agents_hub();
    let last = || {
        hub.borrow()
            .sent_requests_for_test()
            .last()
            .unwrap()
            .clone()
    };
    let press = |app: &mut App, part| press_chat_part(app, |p| *p == part);

    app.permission_tick_for_test();
    app.permission_reply_for_test(Some(MULTI_SCREEN));
    paint(&mut app);
    press(&mut app, ChatPart::PermissionOption(0));
    press(&mut app, ChatPart::PermissionSubmit);
    app.permission_reply_for_test(Some(MULTI_SCREEN));
    assert!(matches!(last(), RpcRequest::Keys { keys, .. } if keys == ["space"]));
    app.permission_reply_for_test(None);
    // space 未生效，画面仍是未勾选状态：绝不能发 enter 提交空答案。
    app.permission_reply_for_test(Some(MULTI_SCREEN));
    let dialog = app
        .shown_chat_view()
        .unwrap()
        .permissions
        .dialog
        .as_ref()
        .unwrap();
    assert!(dialog.error.is_some());
    assert!(
        hub.borrow()
            .sent_requests_for_test()
            .iter()
            .all(|r| !matches!(r, RpcRequest::Keys { keys, .. } if keys == &["enter"]))
    );
}

#[test]
fn chat_markdown_renders_links_tables_alerts_and_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    let assistant = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"See [docs](https://example.com) and `inline`.\n\n> [!NOTE]\n> Important note.\n\n- [x] Done task\n- [ ] Open task\n\n| Col A | Col B |\n| :--- | ---: |\n| left | 42 |\n\n```rust\nfn hi() {}\n```"}]}}"#;
    let other = tempfile::tempdir().unwrap();
    write_claude_session(other.path(), 4242, &[assistant]);
    app.load_chat_for_test("t66", 4242, &[other.path().to_path_buf()]);
    paint(&mut app);

    let view = app.shown_chat_view().unwrap();
    let key = std::sync::Arc::as_ptr(&view.rows[0].item) as usize;
    let layout = &view.layouts[&key];

    assert_eq!(layout.links.len(), 1);
    let (link_rect, link_url) = &layout.links[0];
    assert_eq!(link_url, "https://example.com");
    assert_eq!(
        layout.link_at(link_rect.x + 2.0, link_rect.y + link_rect.h / 2.0),
        Some("https://example.com")
    );
    assert!(layout.plain_text().contains("Important note."));
    assert!(!layout.plain_text().contains("Note\n"));
    assert_eq!(layout.codes.len(), 1);
    assert!(layout.height > 120.0);

    // 悬停在链接矩形上应正确识别并触发 hover_link；拖动划词应不触发 pending_link。
    let painted = view
        .painted_rows
        .iter()
        .find(|p| p.row_key == key)
        .copied()
        .unwrap();
    let gx = painted.origin.0 + link_rect.x + 2.0;
    let gy = painted.origin.1 + link_rect.y + link_rect.h / 2.0;
    assert_eq!(
        app.chat_link_at(gx, gy),
        Some((key, "https://example.com".into()))
    );
    assert!(app.over_chat_link(gx, gy));

    app.press_chat_text(gx, gy);
    assert!(app.shown_chat_view().unwrap().pending_link.is_some());
    // 模拟大幅拖动划词，松开时不应打开链接。
    app.drag_chat_text(gx + 120.0, gy);
    app.pointer.mouse = (gx + 120.0, gy);
    app.finish_chat_text_press();
    assert!(app.shown_chat_view().unwrap().pending_link.is_none());
}

#[test]
fn chat_markdown_showcase_renders_light_and_dark() {
    let assistant = r##"{"type":"assistant","message":{"content":[{"type":"text","text":"# 排版设计验证\n\n## 行内元素与链接\n\n读取`config.toml`后，调用 [`load_config()`](https://example.com/api/load_config) 加载；详见 [渲染规范](https://example.com/spec) 和 ![架构图](arch.png)。\n\n> 普通引用：柔和底色与内缩竖条。\n\n> [!NOTE]\n> 说明提示块：语义色、图标与对称内边距。\n\n> [!WARNING]\n> 警告提示块：浅色模式文字对比度已达 4.5:1 以上。\n\n### 列表与任务\n\n- 一级条目\n  - 二级条目\n    - 三级条目\n- [x] 已完成任务（实心强调色）\n- [ ] 待完成任务（透明底色，在引用卡片上不穿孔）\n\n| 阶段 | 状态 | 耗时 |\n| :--- | :---: | ---: |\n| 解析 | 完成 | 12 ms |\n| 排版 | 完成 | 8 ms |\n\n<details>\n<summary>展开详情说明</summary>\n\n内部代码块与说明文字保持一致留白。\n</details>\n\n$$E = mc^2$$\n\n```rust\nfn load_config() -> Config {\n    Config::default()\n}\n```\n\n```\nplain text block without language tag\n```"}]}}"##;
    for dark in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = chat_app(dark, dir.path());
        app.frame.renderer = Some(offscreen(&app, (1120., 1380.), SCALE));
        app.relayout();
        let other = tempfile::tempdir().unwrap();
        write_claude_session(other.path(), 4242, &[assistant]);
        app.load_chat_for_test("t66", 4242, &[other.path().to_path_buf()]);
        paint(&mut app);
        let key = {
            let view = app.shown_chat_view_mut().unwrap();
            view.stick = false;
            view.scroll = 0.0;
            let key = std::sync::Arc::as_ptr(&view.rows[0].item) as usize;
            // 触发一次链接悬停预览胶囊，方便在截图中直接核对视觉效果。
            view.hover_link = Some((key, "https://example.com/spec".into()));
            key
        };
        assert_eq!(app.shown_chat_view().unwrap().layouts[&key].codes.len(), 3);
        let mode = if dark { "dark" } else { "light" };
        shoot_if_asked(&mut app, &format!("agents-chat-markdown-{mode}"));
    }
}

#[test]
fn chat_markdown_narrow_wide_table_never_overflows() {
    let assistant = r#"{"type":"assistant","message":{"content":[{"type":"text","text":"| ColOne | ColTwo | ColThree | ColFour | ColFive | ColSix |\n| --- | --- | --- | --- | --- | --- |\n| alpha | beta | gamma | delta | epsilon | zeta |"}]}}"#;
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, dir.path());
    app.frame.renderer = Some(offscreen(&app, (320., 600.), SCALE));
    app.relayout();
    let other = tempfile::tempdir().unwrap();
    write_claude_session(other.path(), 4242, &[assistant]);
    app.load_chat_for_test("t66", 4242, &[other.path().to_path_buf()]);
    paint(&mut app);
    let view = app.shown_chat_view().unwrap();
    let col_w = (app.layout.editor.w - 32.0).max(0.0);
    let key = std::sync::Arc::as_ptr(&view.rows[0].item) as usize;
    let layout = &view.layouts[&key];
    assert!(
        layout.width <= col_w + 0.5,
        "layout width {} exceeded column {}",
        layout.width,
        col_w
    );
}

#[test]
fn chat_markdown_rich_narrow_preserves_copy_selection_and_unicode() {
    let raw_code = "fn run() {\n    let who = \"👨‍👩‍👧‍👦中文cafe\u{0301}\";\n    let s = \"alpha_beta_gamma_delta_epsilon_zeta\";\n}";
    let assistant = "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"说明文字带 `inline_code` 与 [链接](https://example.com)。\\n\\n- 一级\\n  - 二级\\n    - 三级\\n\\n> 引用说明\\n>\\n> ```rust\\n> fn quoted() {}\\n> ```\\n\\n| ID | OK | 模块 | 耗时 | 备注 |\\n| --- | --- | --- | --- | --- |\\n| 1 | yes | `markdown` | 5ms | 窄屏中文与长标识符混排 |\\n\\n```rust\\nfn run() {\\n    let who = \\\"👨‍👩‍👧‍👦中文cafe\\u0301\\\";\\n    let s = \\\"alpha_beta_gamma_delta_epsilon_zeta\\\";\\n}\\n```\"}]}}";

    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    app.frame.renderer = Some(offscreen(&app, (420., 640.), SCALE));
    app.relayout();
    let other = tempfile::tempdir().unwrap();
    write_claude_session(other.path(), 4242, &[assistant]);
    app.load_chat_for_test("t66", 4242, &[other.path().to_path_buf()]);
    app.scroll_chat(false, -100_000.0);
    paint(&mut app);

    let view = app.shown_chat_view().unwrap();
    let col_w = (app.layout.editor.w - 32.0).max(0.0);
    let key = std::sync::Arc::as_ptr(&view.rows[0].item) as usize;
    let layout = &view.layouts[&key];
    assert!(
        layout.width <= col_w + 0.5,
        "layout width {} exceeded column {}",
        layout.width,
        col_w
    );
    assert_eq!(layout.codes.len(), 2);
    assert_eq!(layout.codes[1].1, raw_code);
    let plain = layout.plain_text();
    assert!(plain.contains("👨‍👩‍👧‍👦中文cafe\u{0301}"));
    assert!(plain.contains("窄屏中文与长标识符混排"));
    assert!(!plain.contains("•"));
    assert!(!plain.contains("◦"));
    assert!(!plain.contains("▪"));
    let start = plain.find("👨‍👩‍👧‍👦").unwrap();
    assert!(!layout.selection_rects(start..start + "👨‍👩‍👧‍👦".len()).is_empty());

    // 点击第二个代码块的复制按钮应原样复制原始代码（不含行号与标题）。
    app.scroll_chat(false, 100_000.0);
    paint(&mut app);
    press_chat_part(&mut app, |p| matches!(p, ChatPart::CopyCode(0, 1)));
    assert_eq!(app.clipboard_text().as_deref(), Some(raw_code));
}

#[test]
fn chat_triple_click_selects_visual_line_on_wrapped_boundaries_and_unicode() {
    let ascii_url = format!("https://example.com/{}", "a".repeat(120));
    let unicode_run = "中文👨‍👩‍👧‍👦cafe\u{0301}".repeat(10);
    let assistant = format!(
        "{{\"type\":\"assistant\",\"message\":{{\"content\":[{{\"type\":\"text\",\"text\":\"{ascii_url}\\n\\n{unicode_run}\"}}]}}}}"
    );
    let dir = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, dir.path());
    app.frame.renderer = Some(offscreen(&app, (340., 640.), SCALE));
    app.relayout();
    let other = tempfile::tempdir().unwrap();
    write_claude_session(other.path(), 4242, &[&assistant]);
    app.load_chat_for_test("t66", 4242, &[other.path().to_path_buf()]);
    app.scroll_chat(false, -100_000.0);
    paint(&mut app);

    let (key, origin, runs) = {
        let view = app.shown_chat_view().unwrap();
        let key = std::sync::Arc::as_ptr(&view.rows[0].item) as usize;
        let painted = view
            .painted_rows
            .iter()
            .find(|p| p.row_key == key)
            .copied()
            .unwrap();
        let runs = view.layouts[&key].hit_runs_for_test();
        (key, painted.origin, runs)
    };
    let split = runs
        .iter()
        .position(|(_, _, b)| b.start > ascii_url.len())
        .expect("unicode paragraph runs");
    let ascii_runs = &runs[..split];
    let uni_runs = &runs[split..];
    assert!(ascii_runs.len() >= 3 && uni_runs.len() >= 3);

    let triple_click = |app: &mut App, gx: f32, gy: f32| {
        app.pointer.last_click = None;
        app.press_chat_text(gx, gy);
        app.press_chat_text(gx, gy);
        app.press_chat_text(gx, gy);
        app.shown_chat_view()
            .unwrap()
            .selection
            .as_ref()
            .unwrap()
            .range()
    };

    for (label, group) in [("ascii", ascii_runs), ("unicode", uni_runs)] {
        let (_, r0, b0) = group[0].clone();
        let (_, r1, b1) = group[1].clone();
        let (_, rl, bl) = group.last().unwrap().clone();
        assert_eq!(b1.start, b0.end, "{label}: expected contiguous wrapped lines");

        // 上一行末字右半边三击：须选中上一行。
        let sel0 = triple_click(
            &mut app,
            origin.0 + r0.right() - 0.5,
            origin.1 + r0.y + r0.h * 0.5,
        );
        assert_eq!(sel0, b0, "{label}: right half of line 0 end should select line 0");

        // 下一行首字左半边三击：须选中下一行。
        let sel1 = triple_click(
            &mut app,
            origin.0 + r1.x + 0.5,
            origin.1 + r1.y + r1.h * 0.5,
        );
        assert_eq!(sel1, b1, "{label}: left half of line 1 start should select line 1");

        // 从 line 1 向上拖到 line 0 末字右半边：须扩展覆盖 b0.start..b1.end。
        app.drag_chat_text(
            origin.0 + r0.right() - 0.5,
            origin.1 + r0.y + r0.h * 0.5,
        );
        let dragged = app
            .shown_chat_view()
            .unwrap()
            .selection
            .as_ref()
            .unwrap()
            .range();
        assert_eq!(
            dragged,
            b0.start..b1.end,
            "{label}: dragging line selection up to line 0 end should cover both lines"
        );

        // 末行末字右半边三击：须选中完整末行。
        let sel_last = triple_click(
            &mut app,
            origin.0 + rl.right() - 0.5,
            origin.1 + rl.y + rl.h * 0.5,
        );
        assert_eq!(
            sel_last, bl,
            "{label}: right half of last line end should select last line"
        );
    }
    let _ = key;
}

#[test]
fn chat_background_tasks_render_and_do_not_block_sending() {
    use winc_agent::transcript::{BackgroundTask, BackgroundTaskState, Task, TaskStatus};
    for dark in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut app = chat_app(dark, dir.path());
        let idle = mk_term("t66", None, "/repo", "idle", 100, true);
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![idle], 2);
        let lines = [
            r#"{"type":"user","timestamp":"2026-01-02T03:00:00Z","message":{"content":"后台跑一下全量测试"}}"#,
            r#"{"type":"assistant","timestamp":"2026-01-02T03:00:03Z","message":{"content":[{"type":"text","text":"已在后台启动构建和测试任务。"},{"type":"tool_use","id":"bg1","name":"Bash","input":{"command":"cargo test --workspace"}}]}}"#,
        ];
        write_claude_session(dir.path(), 4242, &lines);
        app.load_chat_for_test("t66", 4242, &[dir.path().to_path_buf()]);
        {
            let view = app.shown_chat_view_mut().unwrap();
            let tool_idx = view
                .rows
                .iter()
                .position(|r| matches!(&*r.item, winc_agent::transcript::ChatItem::Tool { .. }))
                .unwrap();
            view.tasks.background = vec![
                BackgroundTask {
                    id: "conv/task-1".into(),
                    kind: "Bash".into(),
                    title: "cargo test --workspace".into(),
                    detail: "Run workspace test suite".into(),
                    state: BackgroundTaskState::Running,
                    duration: None,
                    exit_code: None,
                    item_index: Some(tool_idx),
                },
                BackgroundTask {
                    id: "conv/task-2".into(),
                    kind: "Bash".into(),
                    title: "cargo clippy --workspace --all-targets".into(),
                    detail: String::new(),
                    state: BackgroundTaskState::Done,
                    duration: Some("18s".into()),
                    exit_code: Some(0),
                    item_index: None,
                },
            ];
            view.tasks.rows = vec![
                Task {
                    id: "1".into(),
                    title: "修复后台任务展示".into(),
                    status: TaskStatus::Active,
                },
                Task {
                    id: "2".into(),
                    title: "补充单测与截图验收".into(),
                    status: TaskStatus::Pending,
                },
            ];
            view.tasks.reveal = true;
        }
        paint(&mut app);
        let view = app.shown_chat_view().unwrap();
        assert!(view.tasks.bounds.h > 80.0);
        assert!(view.has_running_background());
        assert!(!view.rows.is_empty());
        // 正在运行的后台任务不能阻塞继续发消息。
        assert!(app.chat_can_send("t66"));
        let mode = if dark { "dark" } else { "light" };
        shoot_if_asked(&mut app, &format!("agents-chat-bg-tasks-{mode}"));

        // 点击运行中的后台任务行应打开其折叠键并设置跳转目标。
        app.press_chat("t66", ChatPart::JumpBackgroundTask(0));
        assert!(app.shown_chat_view().unwrap().pending_jump.is_some());
    }
}

#[test]
fn chat_all_cite_pages_allow_individual_removal() {
    use crate::app::agents::chat::cite::{CiteRole, make_cite_from_message};
    let temp = tempfile::tempdir().unwrap();
    let mut app = chat_app(false, temp.path());
    let view = app.shown_chat_view_mut().unwrap();
    for i in 1..=8 {
        let mut c = make_cite_from_message(i, CiteRole::Assistant, &format!("引用 {i}")).unwrap();
        c.note.set_text(&format!("批注 {i}"));
        assert!(view.push_cite(c));
    }
    shoot_if_asked(&mut app, "agents-chat-eight-cites");
    assert_eq!(app.shown_chat_view().unwrap().cite_start, 5);
    press_chat_part(&mut app, |p| *p == ChatPart::ShowCites(2));
    press_chat_part(&mut app, |p| *p == ChatPart::ShowCites(0));
    press_chat_part(&mut app, |p| *p == ChatPart::RemoveCite(1));
    let view = app.shown_chat_view().unwrap();
    assert_eq!(view.cites.len(), 7);
    assert_eq!(view.cites[0].note.text(), "批注 2");
    assert!(view.active_cite_note.is_none());
    press_chat_part(&mut app, |p| *p == ChatPart::ShowCites(3));
    press_chat_part(&mut app, |p| matches!(p,ChatPart::ShowCites(i) if *i>3));
    press_chat_part(&mut app, |p| *p == ChatPart::RemoveCite(8));
    assert_eq!(app.shown_chat_view().unwrap().cites.len(), 6);
}

#[test]
fn chat_turn_rail_jumps_without_overwriting_composer_or_rebuilding_geometry() {
    let temp = tempfile::tempdir().unwrap();
    let mut app = chat_app(true, temp.path());
    let lines: Vec<_> = (1..=40)
        .map(|i| format!(r#"{{"type":"user","message":{{"content":"第 {i} 个问题"}}}}"#))
        .collect();
    write_claude_session(
        temp.path(),
        4242,
        &lines.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    app.load_chat_for_test("t66", 4242, &[temp.path().to_path_buf()]);
    app.edit_field(|f| f.insert("草稿保持不变"));
    paint(&mut app);
    let v = app.shown_chat_view().unwrap();
    let geometry = v.geometry.as_ref().unwrap();
    let ptr = geometry.places.as_ptr();
    let first = geometry.turns[0].0;
    assert!(v.scroll > 0.);
    press_chat_part(&mut app, |p| *p == ChatPart::Turn(first));
    let v = app.shown_chat_view().unwrap();
    assert_eq!(v.scroll, 0.);
    assert_eq!(v.geometry.as_ref().unwrap().places.as_ptr(), ptr);
    press_chat_part(&mut app, |p| *p == ChatPart::Timeline);
    assert_eq!(
        app.shown_chat_view()
            .unwrap()
            .picker
            .as_ref()
            .unwrap()
            .matches
            .len(),
        40
    );
    shoot_if_asked(&mut app, "agents-chat-turns");
    app.press_chat("t66", ChatPart::PickerRow(28));
    paint(&mut app);
    let v = app.shown_chat_view().unwrap();
    assert!(v.scroll > 0.);
    assert_eq!(v.field.text(), "草稿保持不变");
}
