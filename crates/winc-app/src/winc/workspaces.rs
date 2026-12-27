//! 同一窗口内的多工作区管理：停放槽位、原子移交 [`WindowShell`]、懒加载与宿主窗口关闭确认。

use std::path::PathBuf;

use winc_config::State;
use winc_editor::Editor;

use crate::app::{App, WindowPresence, font_set};
use crate::bench::Bench;

/// 新建工作区槽位时等待状态文件写完的上限：超过后先用宿主窗口内存中的状态，不让界面卡住。
const STATE_WAIT: std::time::Duration = std::time::Duration::from_millis(100);

use super::{Place, Slot, Winc, WindowKey};

/// 正在确认关闭一个宿主窗口及其全部停放工作区的进度。
#[derive(Debug)]
pub(super) struct ClosingHost {
    host: WindowKey,
    asking: Option<(WindowKey, bool)>,
    rest: Vec<WindowKey>,
}

impl Winc {
    /// 查询槽位 `key` 当前的放置状态（显示中或停放）。
    pub(super) fn place_of(&self, key: WindowKey) -> Option<Place> {
        self.windows
            .iter()
            .find(|slot| slot.key == key)
            .map(|slot| slot.place)
    }

    /// 返回槽位 `key` 所在的宿主窗口编号（自身为 `Shown` 时返回 `key`）。
    pub(super) fn host_of(&self, key: WindowKey) -> Option<WindowKey> {
        match self.place_of(key)? {
            Place::Shown => Some(key),
            Place::Parked { host } => Some(host),
        }
    }

    /// 判断槽位 `key` 是否需要向用户弹出确认框后才能关闭/退出。
    pub(super) fn slot_needs_prompt(&self, key: WindowKey) -> bool {
        let Some(slot) = self.windows.iter().find(|s| s.key == key) else {
            return false;
        };
        !slot.app.unsaved_on_quit().is_empty()
            || slot.app.terminal_busy()
            || slot.app.closing_pending()
            || slot.app.has_pending_alerts()
    }

    /// 若槽位 `key` 处于停放状态，将其切回所属宿主窗口显示。
    pub(super) fn ensure_shown(&mut self, key: WindowKey) -> bool {
        match self.place_of(key) {
            Some(Place::Shown) => true,
            Some(Place::Parked { host }) => self.switch_workspace_slot(host, key),
            None => false,
        }
    }

    /// 在同一物理宿主窗口内把显示工作区从 `host_key` 切换到 `target_key`。
    pub(super) fn switch_workspace_slot(
        &mut self,
        host_key: WindowKey,
        target_key: WindowKey,
    ) -> bool {
        if host_key == target_key {
            return true;
        }
        if self.place_of(host_key) != Some(Place::Shown)
            || !matches!(self.place_of(target_key), Some(Place::Parked { .. }))
        {
            return false;
        }
        let from = (self.by_key(host_key))
            .map(|app| (app.own_space_index(), app.window_tint()));
        let sidebar = self.by_key(host_key).map(|app| app.sidebar_state());
        let shell = self.by_key(host_key).and_then(App::take_window_shell);
        if let Some(app) = self.by_key(host_key) {
            app.on_park();
        }
        for slot in &mut self.windows {
            if slot.key == host_key {
                slot.place = Place::Parked { host: target_key };
            } else if slot.key == target_key {
                slot.place = Place::Shown;
            } else if slot.place == (Place::Parked { host: host_key }) {
                slot.place = Place::Parked { host: target_key };
            }
        }
        if let Some(closing) = &mut self.closing_host
            && closing.host == host_key
        {
            closing.host = target_key;
        }
        if let Some(app) = self.by_key(target_key) {
            // 在装入窗口、排版之前换上，否则会先按原来的样子画一帧。
            if let Some(sidebar) = sidebar {
                app.adopt_sidebar(sidebar);
            }
            if let Some(shell) = shell {
                app.install_window_shell(shell);
            } else {
                app.set_presence(WindowPresence::Shown);
                app.flush_pending_alerts();
            }
            app.on_unpark();
            if let Some((index, tint)) = from {
                app.arrive_from(index, tint);
            }
        }
        self.activate(target_key);
        self.refresh_shared();
        true
    }

    /// 在 `from_key` 所属宿主窗口中切换到工作区 `root`：已加载则复用，否则懒加载并切换。
    pub(super) fn switch_workspace_in(
        &mut self,
        from_key: WindowKey,
        root: PathBuf,
    ) -> Option<WindowKey> {
        let root = winc_editor::given_path(&root);
        let host_key = self.host_of(from_key)?;
        let target_canon = crate::app::agents::ownership::canonical(&root);
        let same_host = self
            .windows
            .iter()
            .find(|s| s.key == host_key)
            .is_some_and(|s| {
                s.app.agents.slot_scope.is_none()
                    && s.app
                        .editor
                        .root()
                        .is_some_and(|cur| crate::app::agents::ownership::canonical(cur) == target_canon)
            });
        if same_host {
            if let Some(app) = self.by_key(host_key) {
                app.agents.active_remote = None;
                app.agents.scope = crate::app::agents::AgentScope::CurrentWorkspace;
                app.request_redraw();
            }
            self.activate(host_key);
            return Some(host_key);
        }

        if let Some(existing) = self.shared.window_with(&root, None) {
            let on_same_host = self.host_of(existing) == Some(host_key);
            self.ensure_shown(existing);
            if let Some(app) = self.by_key(existing) {
                app.agents.active_remote = None;
                app.agents.scope = crate::app::agents::AgentScope::CurrentWorkspace;
                if !on_same_host {
                    app.raise();
                }
                app.request_redraw();
            }
            self.activate(existing);
            return Some(existing);
        }

        let new_key = self.create_parked_workspace(host_key, root)?;
        if !self.switch_workspace_slot(host_key, new_key) {
            return None;
        }
        if let Some(app) = self.by_key(new_key) {
            app.init_after_lazy_attach();
            app.agents.active_remote = None;
            app.agents.scope = crate::app::agents::AgentScope::CurrentWorkspace;
            app.request_redraw();
        }
        Some(new_key)
    }

    /// 在 `from_key` 所属宿主窗口中切换到远端范围槽位（`RemoteWorkspace` 或 `Machine`）。
    pub(super) fn switch_remote_scope_in(
        &mut self,
        from_key: WindowKey,
        scope: crate::app::agents::AgentScope,
    ) -> Option<WindowKey> {
        if !matches!(
            scope,
            crate::app::agents::AgentScope::RemoteWorkspace(_)
                | crate::app::agents::AgentScope::Machine(_)
        ) {
            return None;
        }
        let host_key = self.host_of(from_key)?;
        if self
            .windows
            .iter()
            .find(|s| s.key == host_key)
            .is_some_and(|s| s.app.agents.slot_scope.as_ref() == Some(&scope))
        {
            if let Some(app) = self.by_key(host_key) {
                if let crate::app::agents::AgentScope::RemoteWorkspace(ref ws) = scope {
                    app.state
                        .agents
                        .remember_hc_workspace(&ws.machine, &ws.path);
                }
                app.apply_remote_scope(scope);
                app.request_redraw();
            }
            self.activate(host_key);
            return Some(host_key);
        }

        if let Some(existing) = self
            .windows
            .iter()
            .find(|s| s.app.agents.slot_scope.as_ref() == Some(&scope))
            .map(|s| s.key)
        {
            let on_same_host = self.host_of(existing) == Some(host_key);
            self.ensure_shown(existing);
            if let Some(app) = self.by_key(existing) {
                if let crate::app::agents::AgentScope::RemoteWorkspace(ref ws) = scope {
                    app.state
                        .agents
                        .remember_hc_workspace(&ws.machine, &ws.path);
                }
                app.apply_remote_scope(scope);
                app.settle_sidebar();
                if !on_same_host {
                    app.raise();
                }
                app.request_redraw();
            }
            self.activate(existing);
            return Some(existing);
        }

        let new_key = self.create_parked_remote_slot(host_key, scope.clone())?;
        if !self.switch_workspace_slot(host_key, new_key) {
            return None;
        }
        if let Some(app) = self.by_key(new_key) {
            app.init_after_lazy_attach();
            app.apply_remote_scope(scope);
            app.settle_sidebar();
            app.request_redraw();
        }
        Some(new_key)
    }

    /// 创建停放在 `host_key` 名下的空白 `App` 槽位（共享配置、主题与字体）。
    ///
    /// 第三项为 `false` 时状态取自宿主窗口的内存，加入窗口列表后须在后台重读（[`App::reload_state`]）。
    fn create_parked_app(&mut self, host_key: WindowKey) -> Option<(WindowKey, App, bool)> {
        let template = self.template.clone()?;
        let (config, fonts) = self
            .windows
            .iter()
            .find(|s| s.key == host_key)
            .map(|s| (s.app.config.clone(), Some(s.app.fonts())))
            .unwrap_or_default();
        let fonts = match fonts.map_or_else(|| crate::app::new_font_system(&font_set(&config)), Ok)
        {
            Ok(fonts) => fonts,
            Err(e) => {
                eprintln!("plyra: 无法初始化渲染：{e}");
                return None;
            }
        };
        let mut editor = Editor::default();
        editor.tab_width = config.tab_width.unwrap_or(editor.tab_width);
        editor.set_indent_defaults(config.insert_spaces, config.tab_width);
        let (key, proxy) = self.reserve();
        let mut app = App::new(editor, proxy, Bench::off(), config, fonts, template.themes);
        app.watch_git_output();
        app.store.config_path = template.config_path;
        let written = winc_config::state_writer::flush_within(STATE_WAIT);
        let host = (self.windows.iter())
            .find(|s| s.key == host_key)
            .filter(|_| !written);
        app.state = match host {
            Some(host) => host.app.state.clone(),
            None => (template.state_path.as_deref())
                .map(State::load_from)
                .unwrap_or_default(),
        };
        app.load_changelists_from_state();
        app.vim_restore_history();
        app.git.commit.set_flat(!app.git_commit_tree_on());
        let sort = crate::app::CommitSort::from_key(&app.state.commit_sort);
        app.git.commit.set_sort(sort);
        app.restore_panel_sizes();
        app.editor.diff_unified = app.config.diff_inline == Some(true);
        app.editor.diff_aligned = app.config.diff_align_unchanged == Some(true);
        (app.editor).set_align_columns(app.config.align_columns != Some(false));
        (app.editor).set_render_controls(app.render_control_characters());
        app.editor.diff_collapse = app.config.diff_collapse_unchanged != Some(false);
        app.editor.diff_indent_heuristic = app.config.diff_indent_heuristic != Some(false);
        app.apply_preview_state();
        app.store.state_path = template.state_path;
        app.backup.root = template.backup_root;
        app.set_presence(WindowPresence::Parked);
        Some((key, app, written))
    }

    /// 懒加载创建一个停放在 `host_key` 名下的本机工作区槽位（不创建新系统窗口）。
    fn create_parked_workspace(
        &mut self,
        host_key: WindowKey,
        root: PathBuf,
    ) -> Option<WindowKey> {
        let (key, mut app, fresh) = self.create_parked_app(host_key)?;
        app.open_folder_now(&root);
        self.add_with_place(key, app, Place::Parked { host: host_key });
        if !fresh && let Some(app) = self.by_key(key) {
            app.reload_state();
        }
        Some(key)
    }

    /// 懒加载创建一个停放在 `host_key` 名下的远端工作区/主机槽位（不创建新系统窗口）。
    fn create_parked_remote_slot(
        &mut self,
        host_key: WindowKey,
        scope: crate::app::agents::AgentScope,
    ) -> Option<WindowKey> {
        let (key, mut app, fresh) = self.create_parked_app(host_key)?;
        if let crate::app::agents::AgentScope::RemoteWorkspace(ref ws) = scope {
            app.state
                .agents
                .remember_hc_workspace(&ws.machine, &ws.path);
            app.agents.active_remote = Some(ws.clone());
        } else {
            app.agents.active_remote = None;
        }
        app.agents.slot_scope = Some(scope.clone());
        app.agents.scope = scope;
        self.add_with_place(key, app, Place::Parked { host: host_key });
        if !fresh && let Some(app) = self.by_key(key) {
            app.reload_state();
        }
        Some(key)
    }

    /// 发起关闭宿主窗口 `host_key` 及其全部停放工作区。
    pub(super) fn start_close_host(&mut self, host_key: WindowKey) {
        if self.closing_host.is_some() {
            return;
        }
        let mut rest: Vec<WindowKey> = self
            .windows
            .iter()
            .filter(|s| s.key == host_key || s.place == (Place::Parked { host: host_key }))
            .map(|s| s.key)
            .collect();
        // 先检查停放的工作区，当前显示的宿主窗口排最后弹出。
        rest.sort_by_key(|k| *k == host_key);
        for &key in &rest {
            if let Some(app) = self.by_key(key) {
                app.closing.host_close_agreed = false;
            }
        }
        self.closing_host = Some(ClosingHost {
            host: host_key,
            asking: None,
            rest,
        });
        self.advance_close_host();
    }

    /// 推进宿主窗口关闭流程：任一工作区取消时终止并保留全部工作区。
    pub(super) fn advance_close_host(&mut self) {
        loop {
            let Some(closing) = &mut self.closing_host else {
                return;
            };
            if let Some((key, deferred)) = closing.asking {
                let Some(slot) = self.windows.iter().find(|s| s.key == key) else {
                    closing.asking = None;
                    continue;
                };
                if slot.app.closing.host_close_agreed {
                    closing.asking = None;
                    continue;
                }
                if slot.app.closing_pending() {
                    return;
                }
                if !deferred {
                    self.cancel_close_host();
                    return;
                }
                self.ask_to_close_host(key);
                continue;
            }
            let Some(next_key) = closing.rest.pop() else {
                let host = closing.host;
                self.closing_host = None;
                let parked: Vec<WindowKey> = self
                    .windows
                    .iter()
                    .filter(|s| s.place == (Place::Parked { host }))
                    .map(|s| s.key)
                    .collect();
                for key in parked {
                    if let Some(app) = self.by_key(key) {
                        app.finalize_close_parked();
                    }
                }
                self.windows.retain(|s| s.place != (Place::Parked { host }));
                if let Some(app) = self.by_key(host) {
                    app.closing.host_close_agreed = false;
                    app.finalize_close_window();
                }
                self.refresh_shared();
                return;
            };
            self.ask_to_close_host(next_key);
        }
    }

    /// 请求槽位 `key` 同意关闭所属宿主窗口；若停放槽位需要询问，先切到该槽位再弹出。
    fn ask_to_close_host(&mut self, key: WindowKey) {
        if let Some(Place::Parked { host }) = self.place_of(key)
            && self.slot_needs_prompt(key)
        {
            self.switch_workspace_slot(host, key);
        }
        let deferred = self.by_key(key).is_some_and(|app| {
            app.request_host_close();
            !app.closing.host_close_agreed && app.closing_pending() && !app.host_close_pending()
        });
        if let Some(Place::Parked { host }) = self.place_of(key)
            && self
                .windows
                .iter()
                .find(|s| s.key == key)
                .is_some_and(|s| s.app.closing_pending() || s.app.has_pending_alerts())
        {
            self.switch_workspace_slot(host, key);
        }
        if let Some(closing) = &mut self.closing_host {
            closing.asking = Some((key, deferred));
        }
    }

    /// 取消宿主窗口关闭流程并保留全部工作区。
    fn cancel_close_host(&mut self) {
        self.closing_host = None;
        for slot in &mut self.windows {
            slot.app.closing.host_close_agreed = false;
        }
    }

    /// 加入编号为 `key`、放置位置为 `place` 的窗口槽位。
    pub(super) fn add_with_place(&mut self, key: WindowKey, mut app: App, place: Place) {
        if let Some(source) = self.active_key().and_then(|key| self.by_key(key)) {
            app.config_notice(source.user_config_problems());
            app.inherit_config(source);
        }
        app.link.key = Some(key);
        app.link.shared = std::rc::Rc::clone(&self.shared);
        self.shared.lsp_policy(&app.state);
        if app.plugins_wanted()
            && let Some(catalog) = &self.plugin_catalog
        {
            app.receive_plugins(Some(std::sync::Arc::clone(catalog)));
        }
        app.ask_on_quit = std::sync::Arc::clone(&self.shared.ask_on_quit);
        (app.clipboard).share_writes(std::sync::Arc::clone(&self.shared.clipboard_writes));
        if place == Place::Shown {
            self.active.get_or_insert(key);
        }
        let config_rev = app.store.config_rev;
        self.windows.push(Slot {
            key,
            app,
            place,
            config_rev,
            active_at: 0,
        });
        self.refresh_shared();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{SaveChoice, UnseenReclaim, WindowPresence as Presence};
    use winc_agent::RpcRequest;

    fn test_app() -> App {
        let mut app = App::for_test(Editor::default(), Default::default());
        app.config.agents_enabled = Some(true);
        app.config.terminal_enabled = Some(true);
        app.config.hot_exit = Some(false);
        app
    }

    #[test]
    fn closing_agent_tab_window_and_quitting_never_sends_kill() {
        let mut winc = Winc::new(None, None);
        let a = winc.add_detached(test_app());
        let mut parked_app = test_app();
        parked_app.set_presence(Presence::Parked);
        let (b, _) = winc.reserve();
        winc.add_with_place(b, parked_app, Place::Parked { host: a });

        // 附加一个 agent 终端标签，然后关闭它。
        let app = winc.app(a);
        app.attach_agent_tab_for_test("s/w/t1");
        assert!(!app.terminal_busy());
        app.close_tab_for_test(0);

        // 再在显示工作区与停放工作区各附加一个 agent 标签，执行宿主窗口关闭和退出流程。
        winc.app(a).attach_agent_tab_for_test("s/w/t2");
        winc.app(b).attach_agent_tab_for_test("s/w/t3");
        winc.app(a).finalize_close_window();
        winc.app(b).finalize_close_parked();

        winc.app(a).request_quit();
        let _ = winc.settle_for_test();

        let sent = winc.shared.agents.borrow();
        assert!(
            sent.sent_requests_for_test()
                .iter()
                .all(|req| !matches!(req, RpcRequest::Kill { .. })),
            "关闭标签、窗口或退出均不得发送 terminal.kill"
        );
    }

    #[test]
    fn quitting_with_parked_unsaved_workspace_switches_prompts_and_cancel_preserves_all() {
        let mut winc = Winc::new(None, None);
        let mut app_a = test_app();
        app_a.new_dirty_file_for_test("active edit");
        app_a.set_presence(Presence::Shown);
        app_a.install_offscreen_for_test();
        let a = winc.add_detached(app_a);

        let mut app_b = test_app();
        app_b.new_dirty_file_for_test("parked secret");
        app_b.set_presence(Presence::Parked);
        let (b, _) = winc.reserve();
        winc.add_with_place(b, app_b, Place::Parked { host: a });

        // 即使只有停放工作区脏，ask_on_quit 也必须为真。
        winc.app(a).editor.active_mut().unwrap().history.mark_saved();
        assert!(winc.windows.iter().any(|s| s.app.asks_before_quit()));

        // A 同意退出后，退出流程必须切到停放的 B 并弹出保存提示。
        winc.app(a).closing.quit_requested = true;
        let (_, exit) = winc.settle_for_test();
        assert!(!exit);
        assert_eq!(winc.place_of(b), Some(Place::Shown));
        assert_eq!(winc.place_of(a), Some(Place::Parked { host: b }));
        assert!(winc.app(b).closing.prompt.is_some());
        assert!(winc.app(b).overlays.alert.is_some());

        // 用户选择取消：终止退出，两个工作区的内容全部保留。
        winc.app(b).answer_save_prompt_for_test(SaveChoice::Cancel);
        let (_, exit) = winc.settle_for_test();
        assert!(!exit);
        assert!(winc.quitting.is_none());
        assert!(!winc.app(a).closing.quit_requested);
        assert!(!winc.app(b).closing.quit_requested);
        assert_eq!(
            winc.app(a)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("active edit")
        );
        assert_eq!(
            winc.app(b)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("parked secret")
        );
    }

    #[test]
    fn closing_host_window_with_parked_unsaved_workspace_switches_prompts_and_cancel_preserves_all() {
        let mut winc = Winc::new(None, None);
        let mut app_a = test_app();
        app_a.set_presence(Presence::Shown);
        app_a.install_offscreen_for_test();
        let a = winc.add_detached(app_a);

        let mut app_b = test_app();
        app_b.new_dirty_file_for_test("keep me");
        app_b.set_presence(Presence::Parked);
        let (b, _) = winc.reserve();
        winc.add_with_place(b, app_b, Place::Parked { host: a });

        // 第二个独立宿主窗口，使关闭宿主 1 不会退应用。
        let _other = winc.add_detached(test_app());

        winc.start_close_host(a);
        assert_eq!(winc.place_of(b), Some(Place::Shown));
        assert!(winc.app(b).closing.prompt.is_some());
        assert!(winc.app(b).overlays.alert.is_some());

        winc.app(b).answer_save_prompt_for_test(SaveChoice::Cancel);
        let _ = winc.settle_for_test();
        assert!(winc.closing_host.is_none());
        assert!(winc.windows.iter().any(|s| s.key == a));
        assert!(winc.windows.iter().any(|s| s.key == b));
        assert_eq!(
            winc.app(b)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("keep me")
        );
    }

    #[test]
    fn switch_workspace_parks_resources_marks_lsp_idle_and_flushes_alerts_on_return() {
        let dir_a = tempfile::tempdir().expect("创建临时目录 A");
        let dir_b = tempfile::tempdir().expect("创建临时目录 B");
        let mut winc = Winc::new(None, None);

        let mut app_a = test_app();
        app_a.open_folder_now(dir_a.path());
        app_a.new_dirty_file_for_test("draft");
        app_a.set_presence(Presence::Shown);
        app_a.install_offscreen_for_test();
        let a = winc.add_detached(app_a);

        let mut app_b = test_app();
        app_b.open_folder_now(dir_b.path());
        app_b.set_presence(Presence::Parked);
        let (b, _) = winc.reserve();
        winc.add_with_place(b, app_b, Place::Parked { host: a });

        assert!(winc.switch_workspace_slot(a, b));
        assert_eq!(winc.place_of(a), Some(Place::Parked { host: b }));
        assert_eq!(winc.place_of(b), Some(Place::Shown));
        // 刚切走时先留着资源，过一段时间才释放。
        assert!(matches!(
            winc.app(a).unseen_reclaim_for_test(),
            UnseenReclaim::Pending(_)
        ));
        assert!(winc.shared.lsp.borrow().is_parked_for_test(Some(a)));
        assert_eq!(
            winc.app(a)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("draft")
        );

        winc.app(a).queue_alert_for_test("确认删除？");
        winc.refresh_shared();
        assert!(
            winc.shared
                .parked_alerts
                .borrow()
                .iter()
                .any(|p| p == dir_a.path())
        );

        assert!(winc.switch_workspace_slot(b, a));
        assert!(!winc.shared.lsp.borrow().is_parked_for_test(Some(a)));
        assert!(winc.shared.parked_alerts.borrow().is_empty());
        assert!(!winc.app(a).has_pending_alerts());
        assert!(winc.app(a).overlays.alert.is_some());
    }

    #[test]
    fn remember_windows_excludes_parked_workspaces_for_lazy_restore() {
        let dir_a = tempfile::tempdir().expect("创建临时目录 A");
        let dir_b = tempfile::tempdir().expect("创建临时目录 B");
        let state_dir = tempfile::tempdir().expect("创建状态目录");
        let state_path = state_dir.path().join("state.toml");
        let template = super::super::Template {
            config_path: None,
            state_path: Some(state_path.clone()),
            backup_root: None,
            themes: std::sync::Arc::new(winc_theme::Themes::built_in()),
        };
        let mut winc = Winc::new(None, Some(template));
        let mut app_a = test_app();
        app_a.open_folder_now(dir_a.path());
        let a = winc.add_detached(app_a);

        let mut app_b = test_app();
        app_b.open_folder_now(dir_b.path());
        app_b.set_presence(Presence::Parked);
        let (b, _) = winc.reserve();
        winc.add_with_place(b, app_b, Place::Parked { host: a });

        winc.remember_windows_for_test();
        let saved = State::load_from(&state_path);
        assert!(
            !saved.others.iter().any(|p| p == dir_b.path()),
            "停放工作区不应写入 State::others，应在首次切换时懒加载"
        );
    }

    #[test]
    fn switch_remote_scope_isolates_tabs_from_local_workspace() {
        let dir_a = tempfile::tempdir().expect("创建临时目录 A");
        let state_dir = tempfile::tempdir().expect("创建状态目录");
        let template = super::super::Template {
            config_path: None,
            state_path: Some(state_dir.path().join("state.toml")),
            backup_root: None,
            themes: std::sync::Arc::new(winc_theme::Themes::built_in()),
        };
        let mut winc = Winc::new(None, Some(template));

        let mut app_a = test_app();
        app_a.open_folder_now(dir_a.path());
        app_a.new_dirty_file_for_test("local only");
        app_a.set_presence(Presence::Shown);
        app_a.install_offscreen_for_test();
        app_a.adopt_sidebar((true, 311.0));
        let a = winc.add_detached(app_a);

        let scope = crate::app::agents::AgentScope::Machine("cage".into());
        let r = winc
            .switch_remote_scope_in(a, scope.clone())
            .expect("should create remote scope slot");
        assert_ne!(a, r);
        assert_eq!(winc.place_of(a), Some(Place::Parked { host: r }));
        assert_eq!(winc.place_of(r), Some(Place::Shown));
        assert_eq!(winc.app(r).agents.slot_scope.as_ref(), Some(&scope));
        assert!(winc.app(r).is_remote_window());
        // 侧栏跟着窗口走：远端槽位没有目录，也不先收起再展开。
        assert_eq!(winc.app(r).sidebar_state(), (true, 311.0));
        assert!(!winc.app(r).is_blank());
        assert!(
            winc.app(r).editor.documents.is_empty(),
            "remote slot must not inherit local workspace tabs"
        );
        assert_eq!(
            winc.app(a)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("local only")
        );

        let back = winc
            .switch_workspace_in(r, dir_a.path().to_path_buf())
            .expect("should switch back to local workspace slot");
        assert_eq!(winc.app(a).sidebar_state(), (true, 311.0));
        assert_eq!(back, a);
        assert_eq!(winc.place_of(a), Some(Place::Shown));
        assert_eq!(winc.place_of(r), Some(Place::Parked { host: a }));
        assert_eq!(
            winc.app(a)
                .editor
                .active()
                .and_then(|d| d.text().rope())
                .map(ToString::to_string)
                .as_deref(),
            Some("local only")
        );
    }
}
