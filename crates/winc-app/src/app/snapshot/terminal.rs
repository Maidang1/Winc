//! 终端面板的测试：与编辑区分配空间、焦点、拖动改高度、终端里生效的快捷键、多个标签、翻回滚、
//! 选字和复制、查找、绘制结果，以及（手动运行的）连上真实的辅助进程执行命令。

mod editor;
mod groups;
mod outputs;
mod run;
mod tabs;

use super::*;
use crate::app::terminal::{self, TermTab};
use winc_pty::protocol::FromHelper;

/// 本地仿真按开启 shell 集成处理时，集成脚本在 OSC 133 标记中带回的随机数。
///
/// 取 16 位十六进制字符：协议要求命令行带回集成脚本启动时收到的值，长度不影响解析，用固定值即可。
const NONCE: &str = "0123456789abcdef";

/// 打开终端面板，屏幕内容是本地终端仿真读入 `bytes` 之后的结果（不启动辅助进程）。
pub(super) fn show_terminal(app: &mut App, bytes: &str) -> winc_pty::Terminal {
    app.config.terminal_enabled = Some(true);
    app.terminal.primary.open = true;
    app.terminal.height = terminal::DEFAULT_HEIGHT;
    app.relayout();
    let term = add_tab(app, "zsh", bytes);
    app.focus = Focus::Terminal;
    term
}

/// 新开一个本地仿真的标签并切换到它，返回该仿真。
///
/// 测试用返回的仿真响应取历史行的请求，见 [`serve`]。
pub(super) fn add_tab(app: &mut App, process: &str, bytes: &str) -> winc_pty::Terminal {
    let size = app.terminal_size();
    let mut term = winc_pty::Terminal::new(usize::from(size.cols), usize::from(size.rows), 1000);
    term.resize(size);
    term.set_nonce(NONCE.into());
    term.feed(bytes.as_bytes());
    let id = app.terminal.tabs.len() as u16 + 1;
    let mut tab = TermTab::new(id, size);
    for event in term.take_events() {
        if let winc_pty::protocol::Event::Graphics(gfx) = event {
            tab.images.apply(gfx);
        }
    }
    tab.apply(term.take_frame().unwrap());
    tab.process = process.into();
    app.terminal.tabs.push(tab);
    app.terminal.active = app.terminal.tabs.len() - 1;
    term
}

pub(super) use super::click;

#[test]
fn wheel_and_touchpad_scroll_the_terminal_immediately() {
    let mut app = blank_app(false);
    app.config.smooth_scrolling = Some(true);
    show_terminal(&mut app, &"line\r\n".repeat(100));
    let grid = app.terminal_grid();
    app.pointer.mouse = (grid.x + grid.w / 2.0, grid.y + grid.h / 2.0);
    let notch = MouseScrollDelta::LineDelta(0.0, 1.0);
    assert!(!app.wheel_glides(notch));
    app.on_wheel(notch);
    assert_eq!(app.terminal.tab().unwrap().scroll_position().0, 3.0);

    let half_line = f64::from(app.fonts.terminal_line_height * SCALE / 2.0);
    let pixel = MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -half_line));
    assert!(!app.wheel_glides(pixel));
    app.on_wheel(pixel);
    assert_eq!(app.terminal.tab().unwrap().scroll_position().0, 2.5);
    assert!(app.scroll.wheel.glide.is_none());
}

/// 回归：远端主机的集成脚本和 shell 列表尚未准备完时恢复终端标签。
#[cfg(unix)]
#[test]
fn restored_remote_tabs_wait_for_the_shell_setup() {
    use super::remote::{loopback_connection, remote_test};
    use crate::app::remote;
    use std::os::unix::ffi::OsStrExt;
    use std::time::Duration;
    use winc_pty::protocol::ToHelper;
    let _connections = remote_test();
    let dir = sample_folder("terminal-remote-setup");
    let mut app = app_with(&dir.join("short.rs"), true);
    app.config.terminal_enabled = Some(true);
    app.terminal.primary.open = true;
    app.terminal.height = terminal::DEFAULT_HEIGHT;
    let log = app.attach_recording_helper(&dir);
    let started = |app: &App| -> Vec<String> {
        let sent = app.sent_to_helper(&log);
        let commands = sent.iter().filter_map(|m| match m {
            ToHelper::Spawn { args, .. } => args.last(),
            _ => None,
        });
        commands
            .map(|command| String::from_utf8_lossy(command).into_owned())
            .collect()
    };
    let restore = |app: &mut App, target: &winc_backend::Target, shell: &str| {
        let folder = winc_backend::virtual_path(target, b"/srv");
        app.terminal
            .want
            .push(folder.as_os_str().as_bytes().to_vec());
        app.terminal.want_shells = vec![Some(shell.to_owned())];
        let setup = remote::Setup::begin(target, None);
        app.relayout();
        setup
    };

    // 关闭集成时只探测 shell。开启后首次新建终端才写脚本。
    let host = winc_backend::Target::new("me@setup-host").unwrap();
    let root = dir.join("custom server");
    let (tx, rx) = std::sync::mpsc::channel();
    let done = Box::new(move || tx.send(()).unwrap());
    remote::Setup::begin(&host, Some(done)).start(
        loopback_connection(),
        root.to_str().unwrap().into(),
        false,
    );
    rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(!root.exists());
    let shell = remote::shells(&host)
        .into_iter()
        .next()
        .expect("检测到登录 shell")
        .command;
    let setup = restore(&mut app, &host, &shell);
    assert!(started(&app).is_empty());
    assert_eq!(app.terminal_awaited_host().as_ref(), Some(&host));
    drop(setup);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while remote::shell_pending(&host) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(app.terminal_awaited_host().is_none());
    assert!(root.join("shell/wsl.sh").is_file());
    app.relayout();
    let commands = started(&app);
    assert_eq!(commands.len(), 1);
    assert!(
        commands[0].contains(root.join("shell").to_str().unwrap()),
        "{commands:?}"
    );
    assert!(commands[0].contains(&shell), "{commands:?}");
    assert_eq!(app.terminal.tab().unwrap().shell.as_ref(), Some(&shell));
    winc_backend::remote::disconnect(&host);

    let failed = winc_backend::Target::new("me@setup-failed").unwrap();
    let setup = restore(&mut app, &failed, &shell);
    assert_eq!(started(&app).len(), 1);
    drop(setup);
    app.relayout();
    assert_eq!(
        started(&app)[1],
        "cd '/srv' && exec env 'COLORTERM=truecolor' $SHELL -l"
    );
    drop(app);
    std::fs::remove_dir_all(dir).unwrap();
}

/// 回归 #2825：终端内 TUI 开启鼠标上报时，连续按住 Shift 拖选每次都应从新起点建立选区，
/// 而不是沿用上一次的起点；普通 shell 下 Shift 单击仍照常扩展已有选区。
#[test]
fn shift_drag_starts_fresh_selection_when_tui_reports_mouse() {
    use winc_pty::protocol::{Modes, Size};
    use winit::event::MouseButton;
    use winit::keyboard::ModifiersState;

    let dir = sample_folder("term-shift-mouse");
    let mut app = app_with(&dir, false);
    app.terminal.primary.open = true;
    app.relayout();
    let mut term = winc_pty::Terminal::new(80, 10, 0);
    term.feed(b"alpha beta gamma delta epsilon\r\nsecond line here\r\n");
    let frame = term.take_frame().unwrap();
    let mut tab = crate::app::terminal::TermTab::new(
        1,
        Size {
            cols: frame.cols,
            rows: frame.rows,
            ..Default::default()
        },
    );
    tab.apply(frame);
    tab.modes = Modes(Modes::MOUSE_MOTION);
    app.terminal.tabs.push(tab);
    app.terminal.active = 0;
    app.relayout();

    let (_, origin_y) = app.terminal_origin();
    let origin_x = app.terminal_grid().x;
    let cell = app.metrics.terminal_cell;
    let lh = app.fonts.terminal_line_height;
    let pos = |col: usize, row: usize| {
        (
            origin_x + (col as f32 + 0.25) * cell,
            origin_y + (row as f32 + 0.5) * lh,
        )
    };

    app.pointer.modifiers = ModifiersState::SHIFT;
    // 第一次 Shift 拖选：第 0 行 col 0 -> col 5。
    let (ax, ay) = pos(0, 0);
    let (a_end_x, a_end_y) = pos(5, 0);
    app.terminal_mouse_down(ax, ay, MouseButton::Left);
    app.terminal_mouse_drag(a_end_x, a_end_y);
    let first = app.terminal.tab().unwrap().selection.unwrap();
    assert_eq!(first.anchor.line, 0);
    assert_eq!(first.anchor.col, 0);

    // 第二次 Shift 拖选：第 1 行 col 7 -> col 12，TUI 鼠标上报开启时起点必须是新位置而非 (0, 0)。
    let (bx, by) = pos(7, 1);
    let (b_end_x, b_end_y) = pos(12, 1);
    app.terminal_mouse_down(bx, by, MouseButton::Left);
    app.terminal_mouse_drag(b_end_x, b_end_y);
    let second = app.terminal.tab().unwrap().selection.unwrap();
    assert_eq!(
        second.anchor.line, 1,
        "TUI 鼠标上报模式下 Shift 拖选不应沿用旧起点"
    );
    assert!(second.anchor.col >= 7);

    // 关闭鼠标上报后，普通 shell 中 Shift 单击仍扩展已有选区。
    app.terminal.tab_mut().unwrap().modes = Modes::default();
    let (cx, cy) = pos(15, 1);
    app.terminal_mouse_down(cx, cy, MouseButton::Left);
    let extended = app.terminal.tab().unwrap().selection.unwrap();
    assert_eq!(extended.anchor, second.anchor);
    assert!(extended.head.col >= 15);

    std::fs::remove_dir_all(dir).unwrap();
}

/// 回归 #2813：终端链接指向工作区内目录时在文件树定位，指向工作区外目录时打开为文件夹。
#[test]
fn terminal_directory_links_reveal_in_workspace_and_open_outside() {
    let dir = sample_folder("term-dir-link");
    let inside = dir.join("sub");
    let outside = sample_folder("term-dir-link-outside");
    std::fs::create_dir_all(&inside).unwrap();
    let mut app = app_with(&dir, false);
    app.panels.sidebar.visible = false;

    app.open_terminal_resolved(inside.clone(), true);
    assert!(app.panels.sidebar.visible, "工作区内目录应展开侧栏文件树");
    assert_eq!(
        app.editor.workspace.as_ref().and_then(|w| w.current_path()),
        Some(winc_editor::canonical_path(&inside).as_path())
    );

    app.open_terminal_resolved(outside.clone(), true);
    assert_eq!(
        app.editor.root(),
        Some(winc_editor::canonical_path(&outside).as_path()),
        "工作区外目录应作为文件夹打开"
    );

    std::fs::remove_dir_all(dir).unwrap();
    std::fs::remove_dir_all(outside).unwrap();
}

fn feed_and_apply(app: &mut App, term: &mut winc_pty::Terminal, bytes: &[u8]) {
    term.feed(bytes);
    let tab = app.terminal.tab_mut().unwrap();
    for event in term.take_events() {
        if let winc_pty::protocol::Event::Graphics(gfx) = event {
            tab.images.apply(gfx);
        }
    }
    if let Some(frame) = term.take_frame() {
        tab.apply(frame);
    }
}

fn sample_cell_rgb(app: &App, col: usize, row: usize) -> (u8, u8, u8) {
    let (_, origin_y) = app.terminal_origin();
    let grid = app.terminal_grid();
    let cell = app.metrics.terminal_cell;
    let lh = app.fonts.terminal_line_height;
    let x = ((grid.x + (col as f32 + 0.5) * cell) * SCALE).round() as usize;
    let y = ((origin_y + (row as f32 + 0.5) * lh) * SCALE).round() as usize;
    let snap = app.frame.renderer.as_ref().unwrap().snapshot().unwrap();
    let px = snap.pixels[y * snap.width as usize + x];
    ((px >> 16) as u8, (px >> 8) as u8, px as u8)
}

#[test]
fn kitty_unicode_placeholder_renders_in_cells_without_corrupting_prompt() {
    let dir = sample_folder("term-kitty-placeholder");
    let mut app = app_with(&dir.join("short.rs"), false);
    // 1x1 pure red RGB (f=24,s=1,v=1, 3 bytes: [255,0,0]) = "/wAA".
    let mut term = show_terminal(&mut app, "\x1b[?1049h\x1b[1;1Hprompt\x1b[3;5H");
    feed_and_apply(
        &mut app,
        &mut term,
        b"\x1b_Ga=T,U=1,f=24,s=1,v=1,i=1,c=4,r=2;/wAA\x1b\\",
    );
    // Cursor stays at (2, 4) after virtual placement.
    assert_eq!(term.cursor(), (2, 4));
    // Write 4x2 placeholder grid at rows 2..4, cols 4..8 with fg=rgb(0,0,1) (image_id=1).
    let d0 = '\u{0305}';
    let d1 = '\u{030d}';
    let p = '\u{10eeee}';
    let seq = format!(
        "\x1b[3;5H\x1b[38;2;0;0;1m{p}{d0}{d0}{p}{p}{p}\x1b[4;5H{p}{d1}{d0}{p}{p}{p}\x1b[0m"
    );
    feed_and_apply(&mut app, &mut term, seq.as_bytes());
    paint(&mut app);

    // Center of placeholder box (row 2, col 5) renders bright red from virtual image.
    let (r, g, b) = sample_cell_rgb(&app, 5, 2);
    assert!(r > 200 && g < 40 && b < 40, "expected red image pixel, got ({r}, {g}, {b})");
    // Prompt row remains untouched (not scrolled off or painted over).
    assert_eq!(app.terminal.tab().unwrap().rows[0].trimmed(), "prompt");
    // Background cell outside placeholder box is not red.
    let (br, bg, bb) = sample_cell_rgb(&app, 10, 2);
    assert!(br != r || bg != g || bb != b, "image leaked outside placeholder cells");

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn alt_screen_direct_image_scrolls_and_clears() {
    let dir = sample_folder("term-alt-scroll-image");
    let mut app = app_with(&dir.join("short.rs"), false);
    // 1x1 pure green RGB (f=24,s=1,v=1,3 bytes: [0,255,0]) = "AP8A".
    let mut term = show_terminal(&mut app, "\x1b[?1049h\x1b[4;3H");
    feed_and_apply(
        &mut app,
        &mut term,
        b"\x1b_Ga=T,f=24,s=1,v=1,i=2,c=3,r=2,C=1;AP8A\x1b\\",
    );
    paint(&mut app);
    let (r, g, b) = sample_cell_rgb(&app, 3, 3);
    assert!(g > 200 && r < 40 && b < 40, "expected green at row 3, got ({r}, {g}, {b})");

    // Scroll full alt screen up by 2 rows: image moves from row 3 to row 1.
    feed_and_apply(&mut app, &mut term, b"\x1b[2S");
    paint(&mut app);
    let (r1, g1, b1) = sample_cell_rgb(&app, 3, 1);
    assert!(g1 > 200 && r1 < 40 && b1 < 40, "expected green moved to row 1, got ({r1}, {g1}, {b1})");
    let (r3, g3, b3) = sample_cell_rgb(&app, 3, 3);
    assert!(g3 < 150 || r3 > 100 || b3 > 100, "old row 3 should no longer have green image");

    // Clear from (0, 0) removes alt screen direct image.
    feed_and_apply(&mut app, &mut term, b"\x1b[1;1H\x1b[0J");
    assert!(!app.terminal.tab().unwrap().images.has_direct());

    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn primary_image_partially_past_history_top_clips_instead_of_pinning() {
    use winc_pty::protocol::{GraphicsEvent, ImageFormat, ImagePlacement};
    let dir = sample_folder("term-top-clip-image");
    let mut app = app_with(&dir.join("short.rs"), false);
    let mut term = show_terminal(&mut app, "line0\r\nline1\r\nline2\r\n");
    let tab = app.terminal.tab_mut().unwrap();
    // Simulate scrollback starting at absolute line 10 while image starts at line 8 with height 4
    // (rows 8..12), so only rows 10 and 11 should be visible at display rows 0 and 1.
    tab.history = (10, 12);
    let frame = winc_pty::protocol::Frame {
        cols: tab.size.cols,
        rows: tab.size.rows,
        history: (10, 12),
        lines: (0..tab.size.rows).map(|r| (r, winc_pty::protocol::Line::default())).collect(),
        full: true,
        ..Default::default()
    };
    tab.apply(frame);
    // Use a tall 1x16 blue image so aspect-fitting into 4x4 cells fills the full 4-row height.
    tab.images.apply(GraphicsEvent::Transmit {
        id: 77,
        format: ImageFormat::Rgb,
        compressed: false,
        width: 1,
        height: 16,
        data: [0, 0, 255].repeat(16),
        placement: Some(ImagePlacement {
            image_id: 77,
            placement_id: 0,
            alt: false,
            line: 8,
            col: 2,
            cols: 4,
            rows: 4,
            fit_cells: true,
            src_x: 0,
            src_y: 0,
            src_w: 0,
            src_h: 0,
            cell_x: 0,
            cell_y: 0,
            z: 0,
            is_virtual: false,
        }),
    });
    // Scroll to the very top of history (first = 0 -> absolute line 10 at display row 0).
    let max_scroll = (tab.history.1 - tab.history.0) as usize;
    app.terminal.tab_mut().unwrap().scroll = max_scroll;
    paint(&mut app);

    // Column 2 (the left edge of the fitted 1x16 image) has blue at rows 0 and 1, clear at row 2.
    let (r0, g0, b0) = sample_cell_rgb(&app, 2, 0);
    assert!(b0 > 200 && r0 < 40 && g0 < 40, "row 0 should show blue image bottom half, got ({r0}, {g0}, {b0})");
    // Row 2 must NOT show the blue image (previously pinned to 0..4 instead of -2..2).
    let (r2, g2, b2) = sample_cell_rgb(&app, 2, 2);
    assert!(b2 < 150 || r2 > 100 || g2 > 100, "row 2 should be clear when clipped at history top, got ({r2}, {g2}, {b2})");

    let _ = &mut term;
    std::fs::remove_dir_all(dir).unwrap();
}
