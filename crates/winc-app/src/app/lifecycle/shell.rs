//! 系统窗口外壳（[`WindowShell`]）：封装进程中只能有一份的物理窗口对象，
//! 支持在多个工作区 [`App`] 之间原子移交，无需重建窗口或重新挂钩系统回调。

use super::*;

/// 只能由当前显示工作区持有的一份系统窗口外壳。
pub(crate) struct WindowShell {
    /// 系统窗口句柄（非测试构建中恒为 `Some`；测试中允许携带离屏渲染器做移交测试）。
    handle: Option<Arc<Window>>,
    /// GPU 渲染器（非测试构建中恒为 `Some`）。
    renderer: Option<FrameRenderer>,
    /// 显示链接（macOS）。
    #[cfg(target_os = "macos")]
    display_link: Option<crate::macos::DisplayLink>,
    /// 显示链接（Windows）。
    #[cfg(windows)]
    display_link: Option<crate::windows::DisplayLink>,
    /// 窗口左上角红绿灯（macOS）。
    #[cfg(target_os = "macos")]
    traffic_lights: Option<crate::macos::TrafficLights>,
    /// 输入法内容视图上下文（macOS）。
    #[cfg(target_os = "macos")]
    ime_context: Option<std::rc::Rc<crate::macos::InputContext>>,
    /// 窗口输入与命中测试回调（Windows）。
    #[cfg(windows)]
    window_input: Option<crate::windows::WindowInput>,
    /// 窗口放下目标（Windows）。
    #[cfg(windows)]
    file_drop: Option<crate::windows::FileDrop>,
    /// 是否由应用绘制标题栏和窗口按钮。
    controls: bool,
    /// 顶栏两端窗口按钮的排布。
    buttons: WindowControls,
    /// 系统窗口当前是否持有焦点。
    focused: bool,
    /// 系统窗口是否完全被遮挡。
    occluded: bool,
    /// 系统窗口是否处于最小化。
    minimized: bool,
    /// 系统窗口是否全屏。
    fullscreen: bool,
    /// 系统窗口是否置顶。
    always_on_top: bool,
    /// 系统窗口四角的圆角半径（逻辑像素）。
    corner_radii: [f32; 4],
    /// 窗口正常显示时的大小与位置。
    frame: Option<winc_config::WindowFrame>,
    /// 退出全屏完成后是否需要隐藏窗口（macOS）。
    #[cfg(target_os = "macos")]
    hide_after_fullscreen: bool,
    /// 已公开给辅助功能接口的选区（macOS）。
    #[cfg(target_os = "macos")]
    published: Option<crate::app::selected::Picked>,
    /// 最近一次写入 PRIMARY 选区的内容（Linux）。
    #[cfg(target_os = "linux")]
    primary: Option<crate::app::selected::Picked>,
    /// 当前正在显示的桌面门户文件对话框（Unix 非 macOS）。
    #[cfg(all(unix, not(target_os = "macos")))]
    file_dialog: Option<crate::portal::ParentWindow>,
    /// 窗口是否仍处于启动遮蔽状态（Windows）。
    #[cfg(windows)]
    cloaked: bool,
    /// 进入全屏前是否最大化（Windows）。
    #[cfg(windows)]
    fullscreen_was_maximized: bool,
    /// 系统是否支持窗口圆角（Windows）。
    #[cfg(windows)]
    corners_supported: bool,
}

/// 工作区停放多久后释放文件监视和缓存（取自调参）：短于它的来回切换不重建。
const PARK_RELEASE_DELAY: Duration = Duration::from_secs(45);

impl App {
    /// 移交系统窗口外壳前提交输入法组字、结束拖动和弹层、暂停显示链接。
    fn prepare_for_shell_transfer(&mut self) {
        let field_preedit = std::mem::take(&mut self.ime.field_preedit);
        let preedit = std::mem::take(&mut self.ime.preedit);
        self.ime.clear_preedit();
        if !field_preedit.is_empty() {
            self.on_ime(winit::event::Ime::Commit(field_preedit));
        } else if !preedit.is_empty() {
            self.on_ime(winit::event::Ime::Commit(preedit));
        }
        self.ime.allowed = None;
        self.ime.last_area = None;

        self.cancel_touch();
        self.cancel_chord();
        self.dismiss_command_popup();
        self.dismiss_popup();
        self.close_tab_switch();
        self.dismiss_hover_card();
        self.dismiss_lsp_hover();
        self.drop_drags();
        self.agents.pressed = None;
        self.agents.swipe = None;
        #[cfg(target_os = "macos")]
        self.withdraw_selection();

        #[cfg(any(target_os = "macos", windows))]
        if let Some(link) = &mut self.frame.display_link {
            link.set_running(false);
        }
        self.frame.after_paint = None;
        self.frame.next_frame = None;
    }

    /// 取出本工作区持有的 [`WindowShell`]，将其置为 [`window::Presence::Parked`]。
    ///
    /// 非 `Shown` 状态或（非测试构建中）缺少窗口句柄/渲染器时返回 `None`。
    pub(crate) fn take_window_shell(&mut self) -> Option<WindowShell> {
        if !self.presence().is_shown() {
            return None;
        }
        #[cfg(not(test))]
        if !matches!(
            (&self.window.handle, &self.frame.renderer),
            (Some(_), Some(_))
        ) {
            return None;
        }
        self.prepare_for_shell_transfer();

        let shell = WindowShell {
            handle: self.window.handle.take(),
            renderer: self.frame.renderer.take(),
            #[cfg(any(target_os = "macos", windows))]
            display_link: self.frame.display_link.take(),
            #[cfg(target_os = "macos")]
            traffic_lights: self.link.traffic_lights.take(),
            #[cfg(target_os = "macos")]
            ime_context: self.ime.context.take(),
            #[cfg(windows)]
            window_input: self.input.touch.window_input.take(),
            #[cfg(windows)]
            file_drop: self.input.touch.file_drop.take(),
            controls: self.window.controls,
            buttons: self.window.buttons.clone(),
            focused: self.window.focused,
            occluded: self.window.occluded,
            minimized: self.window.minimized,
            fullscreen: self.window.fullscreen,
            always_on_top: self.window.always_on_top,
            corner_radii: self.window.corner_radii,
            frame: self.window.frame,
            #[cfg(target_os = "macos")]
            hide_after_fullscreen: std::mem::take(&mut self.window.hide_after_fullscreen),
            #[cfg(target_os = "macos")]
            published: self.window.published.take(),
            #[cfg(target_os = "linux")]
            primary: self.window.primary.take(),
            #[cfg(all(unix, not(target_os = "macos")))]
            file_dialog: self.window.file_dialog.take(),
            #[cfg(windows)]
            cloaked: std::mem::take(&mut self.window.cloaked),
            #[cfg(windows)]
            fullscreen_was_maximized: std::mem::take(&mut self.window.fullscreen_was_maximized),
            #[cfg(windows)]
            corners_supported: self.window.corners_supported,
        };
        self.window.focused = false;
        self.window.presence = window::Presence::Parked;
        Some(shell)
    }

    /// 装入移交来的 [`WindowShell`]，将其置为 [`window::Presence::Shown`]，
    /// 并同步缩放、外观、标题、输入法、布局、排队确认框与重绘请求。
    pub(crate) fn install_window_shell(&mut self, shell: WindowShell) {
        self.window.handle = shell.handle;
        self.frame.renderer = shell.renderer;
        #[cfg(any(target_os = "macos", windows))]
        {
            self.frame.display_link = shell.display_link;
        }
        #[cfg(target_os = "macos")]
        {
            self.link.traffic_lights = shell.traffic_lights;
            self.ime.context = shell.ime_context;
        }
        #[cfg(windows)]
        {
            self.input.touch.window_input = shell.window_input;
            self.input.touch.file_drop = shell.file_drop;
        }
        self.window.controls = shell.controls;
        self.window.buttons = shell.buttons;
        self.window.focused = shell.focused;
        self.window.occluded = shell.occluded;
        self.window.minimized = shell.minimized;
        self.window.fullscreen = shell.fullscreen;
        self.window.always_on_top = shell.always_on_top;
        self.window.corner_radii = shell.corner_radii;
        self.window.frame = shell.frame;
        #[cfg(target_os = "macos")]
        {
            self.window.hide_after_fullscreen = shell.hide_after_fullscreen;
            self.window.published = shell.published;
        }
        #[cfg(target_os = "linux")]
        {
            self.window.primary = shell.primary;
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            self.window.file_dialog = shell.file_dialog;
        }
        #[cfg(windows)]
        {
            self.window.cloaked = shell.cloaked;
            self.window.fullscreen_was_maximized = shell.fullscreen_was_maximized;
            self.window.corners_supported = shell.corners_supported;
        }
        self.window.hidden = false;
        self.window.presence = window::Presence::Shown;

        let unseen = self.unseen();
        let fg = self.window.focused || self.frame.bench.silent();
        let bg = self.palette.frame_bg;
        if let Some(renderer) = &mut self.frame.renderer {
            renderer.resize();
            renderer.set_background(bg);
            renderer.set_occluded(unseen);
            renderer.set_foreground(fg);
        }
        self.sync_zoom();
        if forced_theme(&self.appearance.theme_choice).is_none()
            && let Some(theme) = self.system_theme()
            && self.palette.dark != (theme == Theme::Dark)
        {
            self.set_theme(theme);
        }
        let title = self
            .window_title()
            .unwrap_or_else(|| winc_layout::PRODUCT_NAME.to_owned());
        self.set_window_title(&title);
        self.sync_fullscreen();
        self.sync_window_corners();
        self.place_traffic_lights();
        self.update_ime_area();
        #[cfg(target_os = "macos")]
        self.update_input_context();
        self.frame.incremental.damage = super::damage::FrameDamage::Full;
        self.relayout();
        self.clamp_scroll();
        self.reset_blink();
        #[cfg(windows)]
        self.sync_window_input();
        self.flush_pending_alerts();
        self.request_redraw();
        if let Some(window) = &self.window.handle {
            window.request_redraw();
        }
    }

    /// 停放工作区：标记 LSP 为空闲，其余资源先留着，停放满 [`PARK_RELEASE_DELAY`] 再释放
    /// （[`App::release_parked`]），来回切换时不必反复重建。
    pub(crate) fn on_park(&mut self) {
        self.link.shared.lsp.borrow_mut().set_parked(self.link.key, true);
        self.window.unseen_reclaim =
            window::UnseenReclaim::Pending(Instant::now() + PARK_RELEASE_DELAY);
    }

    /// 停放一段时间后的资源策略：保留标签、撤销历史、未保存内容、终端与自动备份；
    /// 停止文件监视与 Git 定时刷新，释放图片与缩略图缓存。
    pub(super) fn release_parked(&mut self) {
        self.disk.watcher = None;
        self.disk.extra_watchers.clear();
        self.disk.doc_watchers.clear();
        self.disk.changes_due = None;
        self.git.recheck_due = None;
        self.git.refresh_due = None;
        self.git.log_reload_due = None;
        self.preview.release_bitmaps();
        for preview in self.parked_previews_mut() {
            preview.release_bitmaps();
        }
        *self.caches.minimap.borrow_mut() = crate::view::MinimapCache::default();
        self.caches.sticky_cache.clear();
        self.caches.brace_cache.clear();
        self.caches.ruler_cache.clear();
        self.window.unseen_reclaim = window::UnseenReclaim::Reclaimed;
    }

    /// 切回显示状态时的资源恢复：解除 LSP 停放标记；资源已经释放时重启文件监视并补一次文件和
    /// Git 刷新，监视一直没停时变化已由它报告，不再重查。
    pub(crate) fn on_unpark(&mut self) {
        let kept = matches!(self.window.unseen_reclaim, window::UnseenReclaim::Pending(_))
            && (self.disk.watcher.as_ref()).is_some_and(winc_editor::Watcher::reliable);
        self.link.shared.lsp.borrow_mut().set_parked(self.link.key, false);
        self.lsp_documents_changed();
        self.window.unseen_reclaim = window::UnseenReclaim::Visible;
        self.watch_extra_folders();
        if !kept {
            self.watch_folder();
            self.check_disk();
        }
        if self.git.root.is_some() && !(kept && self.git_watched()) {
            self.git_refresh_status();
        }
        self.refresh_visible_agent_changes();
        self.catch_up_terminals();
        self.request_redraw();
    }

    /// 懒加载的新工作区首次接管 [`WindowShell`] 后执行一次性的窗口初始化。
    pub(crate) fn init_after_lazy_attach(&mut self) {
        self.refresh_exclude();
        self.load_run_configs_for_window();
        self.restore_terminal_for_window();
        self.restore_aux_for_window();
        // 侧栏沿用上一个工作区的，不按这个工作区的现场收起。
        let sidebar = self.sidebar_state();
        self.restore_sidebar_for_window();
        self.adopt_sidebar(sidebar);
        if self.agents_enabled() {
            self.init_agents_sidebar();
        }
        self.announce_readonly();
        self.relayout();
        self.clamp_scroll();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::agents::AgentTarget;
    use winc_editor::Editor;

    fn make_app() -> App {
        App::for_test(Editor::default(), Default::default())
    }

    #[test]
    fn take_window_shell_returns_none_when_not_shown() {
        let mut app = make_app();
        assert_eq!(app.presence(), window::Presence::Headless);
        assert!(app.take_window_shell().is_none());

        app.set_presence(window::Presence::Parked);
        assert!(app.take_window_shell().is_none());
    }

    #[test]
    fn shell_transfer_commits_ime_cancels_drag_and_switches_presence() {
        let mut outgoing = make_app();
        outgoing.new_file();
        outgoing.run(Command::Insert("hello ".into()));
        outgoing.focus = Focus::Editor;
        outgoing.ime.preedit = "world".into();
        outgoing.pointer.drag = Drag::Select {
            by_word: false,
            origin: (0, 0),
        };
        outgoing.agents.pressed = Some((AgentTarget::Overview, (10.0, 20.0)));
        outgoing.set_presence(window::Presence::Shown);
        outgoing.frame.renderer = Some(crate::app::snapshot::offscreen_for_test(&outgoing));

        let mut incoming = make_app();
        incoming.set_presence(window::Presence::Parked);
        incoming.present_alert(
            "确认放弃改动？",
            "",
            vec![AlertButton::new("确定")],
            None,
            |_, _| None,
        );
        assert!(incoming.has_pending_alerts());
        assert!(incoming.overlays.alert.is_none());

        let shell = outgoing
            .take_window_shell()
            .expect("Shown 应用应能移交 WindowShell");

        assert_eq!(outgoing.presence(), window::Presence::Parked);
        assert!(outgoing.frame.renderer.is_none());
        assert!(!outgoing.window.focused);
        assert!(outgoing.ime.preedit.is_empty());
        assert_eq!(outgoing.pointer.drag, Drag::None);
        assert!(outgoing.agents.pressed.is_none());
        let doc = outgoing.editor.active().expect("文档应保留");
        assert_eq!(
            doc.text().rope().expect("文本应为 rope").to_string(),
            "hello world"
        );
        assert!(doc.is_dirty());
        assert!(doc.history.has_changes());

        incoming.install_window_shell(shell);
        assert_eq!(incoming.presence(), window::Presence::Shown);
        assert!(incoming.frame.renderer.is_some());
        assert!(!incoming.window.hidden);
        assert!(!incoming.has_pending_alerts());
        assert!(incoming.overlays.alert.is_some());
    }

    #[test]
    fn parked_resources_are_released_only_after_a_while() {
        let mut app = make_app();
        app.set_presence(window::Presence::Parked);
        app.on_park();
        let now = Instant::now();
        assert!(app.unseen_reclaim_tick(now).is_some());
        assert!(matches!(
            app.window.unseen_reclaim,
            window::UnseenReclaim::Pending(_)
        ));
        assert!(app.unseen_reclaim_tick(now + PARK_RELEASE_DELAY * 2).is_none());
        assert_eq!(app.window.unseen_reclaim, window::UnseenReclaim::Reclaimed);
    }
}
