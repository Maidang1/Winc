//! 终端最近输出的保存和恢复：恢复现场时先写回上次的输出，用户关掉终端时删掉，换目录时保存，
//! 关闭保存时全部删掉。

use super::*;
use winc_config::TerminalSession;
use winc_pty::protocol::{Decoder, ToHelper};

/// 恢复现场：先写回保存的输出、沿用文件名，没保存过的终端起新的文件名；用户关掉的终端删掉保存
/// 的输出，换目录时其余终端先保存；关闭保存时各终端不再保存，保存的输出删掉。
#[test]
fn restored_terminals_replay_and_record_their_output() {
    let dir = sample_folder("terminal-outputs");
    let outputs = dir.join("terminals");
    std::fs::create_dir_all(&outputs).unwrap();
    std::fs::write(outputs.join("saved-1"), "earlier\r\n").unwrap();
    let mut app = app_with(&dir.join("short.rs"), false);
    app.config.terminal_enabled = Some(true);
    app.store.state_path = Some(dir.join("state.json"));
    let session = TerminalSession {
        tabs: vec![dir.clone(), dir.clone()],
        outputs: vec!["saved-1".into()],
        open: true,
        ..TerminalSession::default()
    };
    let restore = |app: &mut App| {
        app.restore_terminal(&session);
        app.terminal.error = None;
        let log = app.attach_recording_helper(&dir);
        paint(app);
        let spawns = app
            .sent_to_helper(&log)
            .into_iter()
            .filter_map(|m| match m {
                ToHelper::Spawn { replay, record, .. } => Some((replay, record)),
                _ => None,
            });
        (log, spawns.collect::<Vec<_>>())
    };
    let (log, spawns) = restore(&mut app);
    let note = winc_i18n::t!("terminal-output-restored");
    let replay = format!("earlier\r\n\x1b[0;2m{note}\x1b[0m\r\n");
    assert_eq!(spawns[0].0, replay.as_bytes());
    assert!(spawns[1].0.is_empty());
    let saved = app.terminal_session_with_tabs(&[]).unwrap().outputs;
    assert_eq!(saved[0], "saved-1");
    for (at, (_, record)) in spawns.iter().enumerate() {
        let path = outputs.join(&saved[at]);
        assert_eq!(record.as_deref(), Some(path.as_os_str().as_encoded_bytes()));
    }

    let ids: Vec<u16> = app.terminal.tabs.iter().map(|tab| tab.id).collect();
    app.confirmed_terminal_close(ids[0], true);
    app.close_all_terminal_tabs();
    // 换目录时连接随即放掉：等记录的脚本写完再读。
    let records = |sent: &[ToHelper]| -> Vec<(u16, bool)> {
        (sent.iter())
            .filter_map(|m| match m {
                ToHelper::Record { tab, save } => Some((*tab, *save)),
                _ => None,
            })
            .collect()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let sent = loop {
        let mut decoder = Decoder::default();
        decoder.push(&std::fs::read(&log).unwrap_or_default());
        let sent: Vec<ToHelper> =
            std::iter::from_fn(|| decoder.next_message().ok().flatten()).collect();
        if sent.contains(&ToHelper::Close { tab: ids[1] }) {
            break sent;
        }
        assert!(std::time::Instant::now() < deadline, "{sent:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(records(&sent), [(ids[0], false), (ids[1], true)]);

    // 关闭保存：各终端不再保存、删掉保存的输出，现场也不再记。
    let (log, _) = restore(&mut app);
    app.config.terminal_restore_output = Some(false);
    app.stop_terminal_outputs();
    let forgotten = records(&app.sent_to_helper(&log));
    assert_eq!(forgotten.len(), 2);
    assert!(forgotten.iter().all(|(_, save)| !save));
    let session = app.terminal_session_with_tabs(&[]).unwrap();
    assert!(session.outputs.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn panel_output_redraws_immediately_and_matches_a_full_frame() {
    let mut app = blank_app(false);
    app.config.ui_animations = Some(false);
    let mut term = show_terminal(&mut app, "");
    let dir = tempfile::tempdir().unwrap();
    let log = app.attach_recording_helper(dir.path());
    app.request_redraw();
    app.paint_now();
    let id = app.terminal.tab().unwrap().id;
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
    app.frame.dirty = false;
    // 即使刚画完一帧也立即请求绘制。两批输出在同一帧之前到达，第二批会滚动整屏。
    app.frame.frame_interval = std::time::Duration::from_secs(1);
    app.schedule_agent_spin(std::time::Instant::now());
    for batch in 0..2 {
        for i in 0..20 {
            term.feed(format!("line {}\r\n", batch * 20 + i).as_bytes());
        }
        let frame = term.take_frame().unwrap();
        let rows: Vec<_> = frame.lines.iter().map(|(row, _)| *row).collect();
        let in_place = !frame.full && frame.scroll == 0;
        app.terminal_message(FromHelper::Frame { tab: id, frame });
        let area = app.terminal_change(id, &rows, in_place).unwrap();
        assert!(area.1.h <= app.layout.terminal.h);
        app.request_terminal_redraw(vec![area]);
        assert!(app.frame.dirty);
    }
    app.paint_now();
    assert!(app.last_frame_was_partial());
    let partial = pixels(&app);
    assert!(partial != before);
    app.frame.renderer.as_mut().unwrap().invalidate();
    app.request_redraw();
    app.paint_now();
    assert!(partial == pixels(&app));

    let (_, lines) = term.lines_between(0, 40);
    assert_eq!(lines.len(), 40);
    for (i, line) in lines.iter().enumerate() {
        assert_eq!(line.trimmed(), format!("line {i}"));
    }
    let tab = app.terminal.tab().unwrap();
    assert_eq!(tab.line(39).unwrap().trimmed(), "line 39");

    // 上翻时新输出不能把视口带走；输入立即发给辅助进程并回到底部。
    app.scroll_terminal(3);
    let top = app.terminal.tab().unwrap().top();
    feed_and_apply(&mut app, &mut term, b"line 40\r\n");
    assert_eq!(app.terminal.tab().unwrap().top(), top);
    app.terminal_input(b"x".to_vec());
    assert_eq!(app.input_sent_to(&log, id), b"x");
    assert_eq!(app.terminal.tab().unwrap().scroll_position().0, 0.0);
}
