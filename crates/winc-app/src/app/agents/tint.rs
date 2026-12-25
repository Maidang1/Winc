//! 工作区底色：决定每个工作区用哪个主色，并按它调整窗口底色和侧栏底色。

use std::sync::Arc;

use winc_theme::Palette;
use winc_theme::tint::{NEUTRAL, SWATCHES, Tint, free_swatch};

use super::AgentScope;
use crate::app::App;

/// 侧栏底色取渐变上的哪一处：侧栏文字的衬底、渐隐都用它。
const SIDEBAR_AT: f32 = 0.35;

/// 按底色调整过的主题。
#[derive(Debug, Clone)]
pub(crate) struct Tinted {
    /// 调整之前的主题。
    base: Arc<Palette>,
    /// 调整之后、正在使用的主题。
    palette: Arc<Palette>,
    /// 窗口底色。
    pub(crate) tint: Tint,
    rgb: u32,
}

impl App {
    /// 返回正在使用的窗口底色；没有启用工作台或窗口有壁纸时为 `None`。
    pub(crate) fn window_tint(&self) -> Option<Tint> {
        if !self.workbench_shown() || self.has_wallpaper() {
            return None;
        }
        let tint = self.agents.tinted.as_ref()?.tint;
        Some(self.swipe_tint(tint))
    }

    /// 现在显示的工作区的键：本机目录是路径，远端是 `hc:机器/路径`；所有工作区没有。
    fn tint_key(&self) -> Option<String> {
        match &self.agents.scope {
            AgentScope::All => None,
            AgentScope::RemoteWorkspace(ws) => Some(format!("hc:{}{}", ws.machine, ws.path)),
            AgentScope::Machine(name) => Some(format!("hc:{name}")),
            AgentScope::CurrentWorkspace => {
                (self.editor.root()).map(|root| root.to_string_lossy().into_owned())
            }
        }
    }

    /// 返回工作区 `key` 的主色：项目设置的窗口颜色优先，其次是记下的序号；都没有时取一个还没有
    /// 用过的颜色并记下。
    fn workspace_rgb(&mut self, key: Option<String>) -> u32 {
        let Some(key) = key else { return NEUTRAL };
        if self.agents.scope == AgentScope::CurrentWorkspace
            && let Some(rgb) = (self.editor.root()).and_then(|r| self.status.colors.get(r))
        {
            return *rgb;
        }
        let swatch = match self.state.agents.tint.get(&key) {
            Some(&at) => at,
            None => {
                let used: Vec<u8> = self.state.agents.tint.values().copied().collect();
                let at = free_swatch(&used);
                self.update_state(move |s| s.agents.set_tint(&key, at));
                at
            }
        };
        SWATCHES[usize::from(swatch) % SWATCHES.len()]
    }

    /// 让主题的窗口底色和侧栏底色跟上现在的工作区；停用工作台后恢复原来的主题。
    ///
    /// 换主题、换工作区之后的排版都会经过这里，没有变化时什么也不做。
    pub(crate) fn sync_workbench_tint(&mut self) {
        // 换过主题：现在的主题不是上次调整出来的，以它为准重新调整。
        let base = match &self.agents.tinted {
            Some(t) if Arc::ptr_eq(&t.palette, &self.palette) => Arc::clone(&t.base),
            _ => Arc::clone(&self.palette),
        };
        if !self.workbench_shown() || self.has_wallpaper() {
            if self.agents.tinted.take().is_some() {
                self.use_tinted_palette(base);
                self.place_traffic_lights();
            }
            return;
        }
        let key = self.tint_key();
        let rgb = self.workspace_rgb(key);
        if let Some(t) = &self.agents.tinted
            && t.rgb == rgb
            && Arc::ptr_eq(&t.palette, &self.palette)
        {
            return;
        }
        let was_none = self.agents.tinted.is_none();
        let tint = Tint::new(rgb, base.dark);
        let mut tinted = (*base).clone();
        tinted.sidebar_bg = tint.at(SIDEBAR_AT);
        tinted.frame_bg = tint.at(0.5);
        let palette = Arc::new(tinted);
        self.agents.tinted = Some(Tinted {
            base,
            palette: Arc::clone(&palette),
            tint,
            rgb,
        });
        self.use_tinted_palette(palette);
        if was_none {
            self.place_traffic_lights();
        }
    }

    fn use_tinted_palette(&mut self, palette: Arc<Palette>) {
        self.palette = palette;
        if let Some(renderer) = &mut self.frame.renderer {
            renderer.set_background(self.palette.frame_bg);
        }
        self.request_redraw();
    }
}
