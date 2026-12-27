//! Markdown 预览的测试：各类块的排版、目录、链接和滚动。

use super::*;

/// 回归（#426）：从别的编辑器复制几百行粘贴到 Markdown 文档里，只粘贴进前面几十行。剪贴板里的
/// HTML 片段被写入的程序截短（片段范围按字符计算，内容含中文时结尾提前），转换后的代码块代替了
/// 完整的纯文本。HTML 只是纯文本的开头一段时改用纯文本；完整的照常写成代码块。
#[test]
fn a_cut_short_html_copy_pastes_the_whole_text() {
    let (mut app, dir) = live_doc("md-paste-cut", "前文\n");
    put_caret(&mut app, "前文", true);
    let lines: Vec<String> = (1..=300)
        .map(|i| format!("let x{i} = \"第{i}行\";"))
        .collect();
    let text = lines.join("\n");
    let html = |count: usize| format!("<pre>{}</pre>", lines[..count].join("\n"));
    app.clipboard.copied = Some(text.clone());
    // 截短的片段没有结束标签。
    app.clipboard.copied_html = Some(html(40).trim_end_matches("</pre>").to_owned());
    app.paste();
    assert!(doc_text(&app).ends_with(&format!("{text}\n")));
    assert!(!doc_text(&app).contains("```"));

    app.run(winc_editor::Command::Insert("\n\n".into()));
    app.clipboard.copied_html = Some(html(300));
    app.paste();
    assert!(doc_text(&app).ends_with(&format!("```\n{text}\n```\n")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn select_all_in_code_block_selects_code_first_then_document() {
    let md = "Intro prose.\n\n```rust\nlet a = 1;\nlet b = 2;\n```\n\nMiddle prose.\n\n```rust\nlet c = 3;\n```\n";
    let (mut app, dir) = live_doc("md-select-all-code", md);
    let layout = app.preview.markdown.layout.as_ref().unwrap();
    let full = layout.text(0, layout.chars());
    let offset = full.find("let a").unwrap();
    let from = full[..offset].chars().count();
    let to = from + "let a".chars().count();

    // 选区位于第一个代码块内：第一次全选仅选中该代码块。
    app.preview.markdown.selection = Some((from, to));
    app.markdown_select_all();
    assert_eq!(
        app.markdown_selected_text().as_deref(),
        Some("let a = 1;\nlet b = 2;")
    );

    // 已全选该代码块后再次全选：扩大到整篇文档。
    app.markdown_select_all();
    let whole = app.markdown_selected_text().unwrap();
    assert!(whole.contains("Intro prose."));
    assert!(whole.contains("let c = 3;"));

    // 选区位于正文中：直接全选整篇文档。
    app.preview.markdown.selection = Some((0, 5));
    app.markdown_select_all();
    assert_eq!(app.markdown_selected_text().as_deref(), Some(full.as_str()));

    let _ = std::fs::remove_dir_all(&dir);
}

fn split_markdown() -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("split.md");
    std::fs::write(&path, "# Heading\n".repeat(80)).unwrap();
    let mut app = app_with(&path, false);
    app.set_preview_mode(PreviewMode::Split);
    app.wait_for_markdown();
    app.paint_now();
    (app, dir)
}

#[test]
fn split_markdown_clips_the_heading_above_the_body() {
    let (mut app, _dir) = split_markdown();
    let area = app.preview.markdown.area;
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    let (left, pad) = (laid.left, laid.pad);
    // 将第一个标题的下边缘移至正文上方的留白中。
    app.scroll_markdown_to(laid.blocks[0].block.height + pad / 2.0);
    paint_once(&mut app);

    let image = app.frame.renderer.as_ref().unwrap().snapshot().unwrap();
    let x = (left * SCALE) as usize..((area.right() - pad) * SCALE) as usize;
    let top = (area.y * SCALE) as usize;
    let body = ((area.y + pad) * SCALE) as usize;
    let width = image.width as usize;
    let background = image.pixels[top * width + x.start];
    let ink = |y: usize| {
        image.pixels[y * width..][x.clone()]
            .iter()
            .any(|&pixel| pixel != background)
    };
    assert!(!(top..body).any(ink));
    assert!((body..body + (100.0 * SCALE) as usize).any(ink));
}

#[test]
fn split_markdown_wheel_up_from_bottom() {
    use winit::event::TouchPhase;

    let (mut app, _dir) = split_markdown();
    let source = app.layout.text;
    app.on_mouse_move(source.x + 40.0, source.y + 80.0);
    app.on_wheel_event(MouseScrollDelta::LineDelta(0.0, -100.0), TouchPhase::Moved);
    app.paint_now();
    let max = app.max_scroll_line();
    let bottom = app.preview.markdown.scroll();
    assert_eq!(app.editor.active().unwrap().scroll_line, max);

    let area = app.preview.markdown.area;
    app.on_mouse_move(area.x + area.w / 2.0, area.y + 80.0);
    app.on_wheel_event(MouseScrollDelta::LineDelta(0.0, 1.0), TouchPhase::Moved);
    let target = app.preview.markdown.scroll();
    assert!(target < bottom);
    // 按窗口绘制的方式将源代码的滚动位置对齐到像素，预览仍须保留滚轮的位移。
    app.paint_now();
    assert_eq!(app.preview.markdown.scroll(), target);
    assert!(app.editor.active().unwrap().scroll_line < max);

    app.on_wheel_event(MouseScrollDelta::LineDelta(0.0, -1.0), TouchPhase::Moved);
    app.paint_now();
    assert_eq!(bottom, app.preview.markdown.max_scroll());
    assert_eq!(app.preview.markdown.scroll(), bottom);
    assert_eq!(app.editor.active().unwrap().scroll_line, max);
}

#[test]
fn markdown_loads_base64_and_svg_data_images_without_remote_images() {
    use std::time::{Duration, Instant};

    use crate::app::preview::markdown::{ImageSlot, image_path};

    // 1x1 PNG 与 4x4 SVG（后者使用 HTML <img> 且逗号后带空白）。
    let png_url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let svg_url = "data:image/svg+xml;base64, PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSI0IiBoZWlnaHQ9IjQiLz4=";
    let md = format!("![png]({png_url})\n\n<img src=\"{svg_url}\" alt=\"svg\">\n");

    let (mut app, dir) = live_doc("markdown-base64-images", &md);
    app.config.markdown_remote_images = Some(false);
    app.paint_now();

    // 未保存文档（doc = None）且禁用远程图片时也能解析 data:image/... 路径键。
    let png_key = image_path(None, png_url, false).expect("png data key");
    let svg_key = image_path(None, svg_url, false).expect("svg data key");

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        app.poll_markdown();
        let ready = |key: &PathBuf| {
            matches!(
                app.preview.markdown.images.get(key),
                Some(ImageSlot::Ready { .. })
            )
        };
        if ready(&png_key) && ready(&svg_key) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let size_of = |key: &PathBuf| match app.preview.markdown.images.get(key) {
        Some(ImageSlot::Ready { width, height, .. }) => Some((*width, *height)),
        _ => None,
    };
    assert_eq!(size_of(&png_key), Some((1, 1)));
    assert_eq!(size_of(&svg_key), Some((4, 4)));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn code_block_wrap_toggle_persists_state_and_enables_horizontal_scroller() {
    let long_code = format!(
        "```rust\nfn build_pipeline(input: &str) -> Result<String, Error> {{\n    let long_value = \"{}\";\n    Ok(format!(\"{{input}}: {{long_value}}\"))\n}}\n```\n",
        "segment_".repeat(26)
    );
    let (mut app, dir) = live_doc("md-code-wrap-toggle", &long_code);
    app.set_preview_mode(PreviewMode::Preview);
    paint(&mut app);

    // 默认开启自动换行：长代码行折成多行，不创建横向滚动区域。
    let laid = app
        .preview
        .markdown
        .layout
        .as_ref()
        .expect("markdown layout");
    let wrapped_height = laid.blocks[0].block.height;
    assert!(laid.blocks[0].block.scrolls.is_empty());

    // 悬停代码块露出换行切换按钮，点击后切换到横向滚动并记住状态。
    let code_rect = app.hits.markdown_codes[0];
    app.on_mouse_move(code_rect.x + 12.0, code_rect.y + 12.0);
    shoot_if_asked(&mut app, "md-code-wrap-on");
    let idx = app
        .hits
        .markdown_links
        .iter()
        .position(|(_, url, ..)| url == crate::app::preview::markdown::laid::CODE_WRAP)
        .expect("code block hover should expose wrap toggle button");
    app.open_markdown_link(idx);
    assert!(app.state.markdown_code_nowrap);

    // State 持久化往返保留 `markdown_code_nowrap`。
    let roundtrip = winc_config::State::parse(&app.state.to_json());
    assert!(roundtrip.markdown_code_nowrap);

    // 重排后代码块单行显示并注册横向 Scroller（高度小于折行态）。
    shoot_if_asked(&mut app, "md-code-wrap-off");
    let laid = app
        .preview
        .markdown
        .layout
        .as_ref()
        .expect("markdown layout");
    let block = &laid.blocks[0].block;
    assert!(block.height < wrapped_height);
    assert_eq!(block.scrolls.len(), 1);
    assert!(block.scrolls[0].max() > 0.0);
    assert!(block.scrolls[0].bg.is_some());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn source_list_tab_rechecks_fences_after_an_earlier_edit() {
    use winit::keyboard::{ModifiersState, NamedKey};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list.md");
    std::fs::write(&path, "1. first\n2. ").unwrap();
    let mut app = app_with(&path, false);
    app.focus = Focus::Editor;
    app.run(Command::DocEnd { extend: false });
    app.press_editor_key(NamedKey::Tab);
    assert_eq!(doc_text(&app), "1. first\n   1. ");
    app.pointer.modifiers = ModifiersState::SHIFT;
    app.press_editor_key(NamedKey::Tab);
    assert_eq!(doc_text(&app), "1. first\n2. ");

    app.pointer.modifiers = ModifiersState::empty();
    app.run(Command::DocStart { extend: false });
    app.run(Command::Insert("```\n".into()));
    app.run(Command::DocEnd { extend: false });
    app.press_editor_key(NamedKey::Tab);
    assert_eq!(doc_text(&app), "```\n1. first\n2.  ");
}

#[test]
fn shifting_a_list_preserves_blank_lines_and_selection_history() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("list.md");
    let original = "1. A\r\n2. 中文\r\n \t\r\n   - child";
    std::fs::write(&path, original).unwrap();
    let mut app = app_with(&path, false);
    app.focus = Focus::Editor;
    let selection = Selection::new(11, 9);
    app.editor.active_mut().unwrap().selection = selection;
    app.press_editor_key(winit::keyboard::NamedKey::Tab);
    let shifted = "1. A\r\n   1. 中文\r\n \t\r\n      - child";
    assert_eq!(doc_text(&app), shifted);
    app.run(Command::Undo);
    assert_eq!(doc_text(&app), original);
    assert_eq!(app.editor.active().unwrap().selection, selection);
    app.run(Command::Redo);
    assert_eq!(doc_text(&app), shifted);
    assert_eq!(
        app.editor.active().unwrap().selection,
        Selection::new(14, 12)
    );
}

#[test]
fn pinned_toc_prevents_wide_table_left_bleed() {
    let md = "---\nname: agent\ndescription: A long YAML front matter value that renders as a wide metadata table at the top of the document.\n---\n\n# Heading 1\n\n## Heading 2\n\n| A | B | C | D | E | F |\n| --- | --- | --- | --- | --- | --- |\n| 1111111111 | 2222222222 | 3333333333 | 4444444444 | 5555555555 | 6666666666 |\n";
    let (mut app, dir) = live_doc("md-pinned-toc-bleed", md);
    app.panels.sidebar.visible = false;
    app.config.markdown_line_numbers = Some(false);

    // 关闭大纲指示条且无行号、块手柄时，宽表格与 YAML 头信息表格可向两侧留白延伸。
    app.config.markdown_outline = Some(false);
    app.state.markdown_toc_pinned = false;
    paint(&mut app);
    let bleed = app.preview.markdown.layout.as_ref().unwrap().key.bleed;
    assert!(bleed.0 > 0.0 && bleed.1 > 0.0);

    // 显示大纲指示条（无论是否钉住目录）时，指示条紧贴正文左侧，表格不再向左延伸以免重叠，右侧仍可延伸。
    app.config.markdown_outline = None;
    paint(&mut app);
    let bleed = app.preview.markdown.layout.as_ref().unwrap().key.bleed;
    assert_eq!(bleed.0, 0.0);
    assert!(bleed.1 > 0.0);

    app.state.markdown_toc_pinned = true;
    paint(&mut app);
    let bleed = app.preview.markdown.layout.as_ref().unwrap().key.bleed;
    assert_eq!(bleed.0, 0.0);
    assert!(bleed.1 > 0.0);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 宽于预览区域的图：全屏按钮在露出的部分内。全屏查看时按住主修饰键滚动缩放图，不改变字号。
#[test]
fn a_wide_diagram_opens_and_zooms_in_the_full_view() {
    use crate::app::preview::markdown::laid::EXPAND;
    use winit::event::TouchPhase;

    let row: String = (0..24)
        .map(|i| format!("  A{i}[Node number {i}] --> A{}\n", i + 1))
        .collect();
    let md = format!("# T\n\n```mermaid\nflowchart LR\n{row}```\n");
    let (mut app, dir) = live_doc("md-wide-diagram", &md);
    let area = app.preview.markdown.area;
    let diagram = app.hits.markdown_codes[0];
    assert!(diagram.right() > area.right());
    app.pointer.mouse = (area.x + area.w / 2.0, diagram.y + 10.0);
    paint(&mut app);
    let button = (app.hits.markdown_links.iter())
        .find(|(_, url, ..)| url.as_str() == EXPAND)
        .unwrap()
        .0;
    assert!(button.x >= area.x && button.right() <= area.right());

    click(&mut app, (button.x + 14.0, button.y + 14.0));
    paint(&mut app);
    let zoom = |app: &App| app.preview.markdown.diagram.as_ref().unwrap().zoom;
    let (before, size) = (zoom(&app), app.config.markdown_size);
    app.pointer.mouse = (area.x + area.w / 2.0, area.y + area.h / 2.0);
    app.pointer.modifiers = if cfg!(target_os = "macos") {
        ModifiersState::SUPER
    } else {
        ModifiersState::CONTROL
    };
    app.on_wheel_event(MouseScrollDelta::LineDelta(0.0, 1.0), TouchPhase::Moved);
    assert_ne!(zoom(&app), before);
    assert_eq!(app.config.markdown_size, size);

    let _ = std::fs::remove_dir_all(&dir);
}

/// 强制用尽屏外预算，避免测试结果受字体缓存和机器速度影响。
fn deferred_preview() -> (App, tempfile::TempDir) {
    let mut text = String::new();
    for i in 0..700 {
        if i == 500 {
            text.push_str("## Destination\n\n");
        } else if i % 5 == 0 {
            text.push_str(&format!("> [!NOTE]\n> 提示 {i}\n\n"));
        } else {
            text.push_str(&format!("段落 {i} **abc**\n\n"));
        }
    }
    preview_with_expired_budget(&text)
}

fn preview_with_expired_budget(text: &str) -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long.md");
    std::fs::write(&path, text).unwrap();
    let mut app = app_with(&path, false);
    paint(&mut app);
    app.preview.markdown.catch_up.budget = Some(std::time::Duration::ZERO);
    app.set_preview_mode(PreviewMode::Preview);
    app.wait_for_markdown();
    paint_once(&mut app);
    (app, dir)
}

#[test]
fn deferred_preview_paints_visible_blocks_and_keeps_selection_at_destination() {
    let (mut app, _dir) = deferred_preview();
    let md = &app.preview.markdown;
    let laid = md.layout.as_ref().unwrap();
    assert!(md.catch_up.pending && laid.stale[500]);
    assert!(laid.blocks[500].block.is_shed());
    assert!(
        laid.blocks_in(0.0, md.area.h)
            .all(|i| !laid.stale[i] && !laid.blocks[i].block.items.is_empty())
    );
    let pending = laid.stale.iter().filter(|&&s| s).count();
    app.jump_to_anchor("destination");
    paint_once(&mut app);
    let md = &app.preview.markdown;
    let laid = md.layout.as_ref().unwrap();
    assert!(md.pending_anchor.is_none());
    assert!(laid.stale.iter().filter(|&&s| s).count() < pending);
    assert!(!laid.stale[500]);
    let y = laid.tops[500] - md.scroll();
    assert!(y.abs() < 1.0, "{y}");
    assert!(
        laid.blocks_in(md.scroll() - laid.pad, md.scroll() + md.area.h - laid.pad)
            .all(|i| !laid.stale[i] && !laid.blocks[i].block.is_shed())
    );
    let start = laid.starts[500];
    app.preview.markdown.selection = Some((start + 11, start));
    app.preview.markdown.catch_up.budget = None;
    paint_once(&mut app);
    let md = &app.preview.markdown;
    let laid = md.layout.as_ref().unwrap();
    assert!(!md.catch_up.pending && !laid.pending());
    assert!((laid.tops[500] - md.scroll() - y).abs() < 1.0);
    assert_eq!(app.markdown_selected_text().as_deref(), Some("Destination"));
}

#[test]
fn deferred_preview_keeps_distant_live_caret_and_finishes_like_full_layout() {
    let (mut app, _dir) = deferred_preview();
    let byte = doc_text(&app).find("段落 603").unwrap();
    let doc = app.editor.active_mut().unwrap();
    doc.selection = winc_core::Selection::point(doc.text().rope().unwrap().byte_to_char(byte));
    app.start_live_editing();
    paint_once(&mut app);
    let md = &app.preview.markdown;
    let laid = md.layout.as_ref().unwrap();
    let (_, y, _) = laid.caret_point(byte).unwrap();
    let screen = y - md.scroll();
    assert!(md.catch_up.pending && (0.0..md.area.h).contains(&screen));
    app.preview.markdown.catch_up.budget = None;
    paint_once(&mut app);
    let md = &app.preview.markdown;
    let laid = md.layout.as_ref().unwrap();
    assert!(!laid.pending());
    assert!((laid.caret_point(byte).unwrap().1 - md.scroll() - screen).abs() < 1.0);
    let expected = (
        laid.tops.clone(),
        laid.starts.clone(),
        laid.text(0, laid.chars()),
    );
    app.preview.markdown.layout = None;
    paint_once(&mut app);
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert_eq!(laid.tops, expected.0);
    assert_eq!(laid.starts, expected.1);
    assert_eq!(laid.text(0, laid.chars()), expected.2);
}

#[test]
fn deferred_preview_selection_does_not_force_full_layout() {
    let (mut app, _dir) = deferred_preview();
    app.markdown_select_all();
    paint_once(&mut app);
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert!(laid.pending() && laid.stale[350]);
    assert_eq!(app.preview.markdown.selection, Some((0, laid.chars())));
    let selected = app.markdown_selected_text().unwrap();
    assert!(selected.contains("Destination"));
    assert!(selected.contains("段落 699 abc"));
    app.preview.markdown.catch_up.budget = None;
    paint_once(&mut app);
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert!(!laid.pending());
    assert_eq!(app.preview.markdown.selection, Some((0, laid.chars())));
}

/// 末尾空段会让 512 段文档越过缓存释放阈值，两边都应优先排首屏。
/// 用是否发生字形排版、是否继续使用原数组来验证，不依赖墙钟速度。
#[test]
fn deferred_preview_is_independent_of_the_shed_threshold() {
    use crate::app::preview::markdown::laid::SHED_BLOCKS;

    let paragraph =
        "混排 **中文** 和 English、`code`、*强调*、[链接](https://example.com)。".repeat(12);
    for count in [511, 512, 513] {
        let text = (0..count)
            .map(|i| format!("条目 {i} {paragraph}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        for suffix in ["", "\n\n"] {
            let (mut app, _dir) = preview_with_expired_budget(&format!("{text}{suffix}"));
            let md = &app.preview.markdown;
            let laid = md.layout.as_ref().unwrap();
            let n = count + usize::from(!suffix.is_empty());
            assert_eq!(laid.blocks.len(), n);
            assert!(md.catch_up.pending && laid.pending(), "{n} blocks");
            assert!(
                laid.blocks_in(0.0, md.area.h)
                    .all(|i| !laid.stale[i] && !laid.blocks[i].block.items.is_empty())
            );
            assert!(laid.stale[count - 1] && laid.blocks[count - 1].block.items.is_empty());
            let next = laid.stale.iter().position(|&s| s).unwrap();
            let remaining = laid.stale.iter().filter(|&&s| s).count();
            let storage = (
                laid.blocks.as_ptr(),
                laid.tops.as_ptr(),
                laid.starts.as_ptr(),
            );
            paint_once(&mut app);
            let laid = app.preview.markdown.layout.as_ref().unwrap();
            assert_eq!(
                storage,
                (
                    laid.blocks.as_ptr(),
                    laid.tops.as_ptr(),
                    laid.starts.as_ptr()
                )
            );
            assert_eq!(laid.stale.iter().filter(|&&s| s).count(), remaining - 1);
            assert!(!laid.stale[next]);
            assert_eq!(laid.blocks[next].block.is_shed(), n > SHED_BLOCKS);
            // 预算用尽时跳到尚未排版的段落，本帧必须仍能看到它。
            let target = count - 40;
            app.scroll_markdown_to(laid.tops[target]);
            paint_once(&mut app);
            let md = &app.preview.markdown;
            let laid = md.layout.as_ref().unwrap();
            assert!(!laid.stale[target] && !laid.blocks[target].block.items.is_empty());
            assert!((laid.tops[target] - md.scroll()).abs() < md.area.h);
        }
    }
}

#[test]
fn deferred_preview_shares_repeated_blocks_across_frames() {
    let mut blocks: Vec<_> = (0..700).map(|i| format!("第 {i} 段")).collect();
    // 第一块超过三屏，首帧额外测量第二块，下一帧恰好测到第三块。
    blocks[0] = format!("```\n{}```", "line\n".repeat(200));
    blocks[600] = blocks[2].clone();
    let (mut app, _dir) = preview_with_expired_budget(&blocks.join("\n\n"));
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert!(laid.stale[2] && laid.stale[600]);
    paint_once(&mut app);
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert!(!laid.stale[2] && laid.stale[600]);
    // 用另一帧完成余下的补排，确认重复段落共用之前的测量。
    app.preview.markdown.catch_up.budget = None;
    paint_once(&mut app);
    let laid = app.preview.markdown.layout.as_ref().unwrap();
    assert!(!laid.pending() && laid.measured.is_empty());
    assert!(std::sync::Arc::ptr_eq(
        &laid.blocks[2].block,
        &laid.blocks[600].block
    ));
}
