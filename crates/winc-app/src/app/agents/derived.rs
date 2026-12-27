//! 由注册表算出的列表的缓存：侧栏分组和底栏工作区每帧都要用，内容没变时不重算。

use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winc_config::HcWorkspace;
use winc_theme::Palette;

use super::AgentScope;
use crate::app::App;

/// 缓存最长用多久：没有列进 [`Key`] 的因素（界面语言、目录在磁盘上的变化）最多晚这么久生效。
const MAX_AGE: Duration = Duration::from_secs(2);

/// 列表内容取决于哪些状态；任何一项变了都重算。
#[derive(Clone)]
pub(crate) struct Key {
    revision: u64,
    changes: u64,
    organization: u64,
    scope: AgentScope,
    root: Option<PathBuf>,
    workspaces: Vec<PathBuf>,
    remotes: Vec<HcWorkspace>,
    alerts: Vec<PathBuf>,
    palette: Arc<Palette>,
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
            && self.changes == other.changes
            && self.organization == other.organization
            && self.scope == other.scope
            && self.root == other.root
            && self.workspaces == other.workspaces
            && self.remotes == other.remotes
            && self.alerts == other.alerts
            && Arc::ptr_eq(&self.palette, &other.palette)
    }
}

/// 一份算好的列表和算它时的状态。
pub(crate) struct Cache<T>(RefCell<Option<(Key, Instant, Rc<T>)>>);

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Self(RefCell::new(None))
    }
}

impl<T> Cache<T> {
    /// 返回 `key` 对应的列表，没有或过期时用 `build` 重算。`build` 期间不占用缓存。
    pub(crate) fn get_or(&self, key: Key, build: impl FnOnce() -> T) -> Rc<T> {
        if let Some((cached, at, value)) = &*self.0.borrow()
            && *cached == key
            && at.elapsed() < MAX_AGE
        {
            return Rc::clone(value);
        }
        let value = Rc::new(build());
        *self.0.borrow_mut() = Some((key, Instant::now(), Rc::clone(&value)));
        value
    }
}

impl App {
    /// 现在的列表取决于哪些状态。
    pub(crate) fn agent_lists_key(&self) -> Key {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        // 只在偏好变更或跨过唤醒时刻时失效，不把每帧的时间戳放进缓存键。
        let mut organization = DefaultHasher::new();
        let now = super::board::now_ms();
        for (address, entry) in &self.state.agents.session_list {
            address.hash(&mut organization);
            entry.hash(&mut organization);
            (entry.wake_ms > now).hash(&mut organization);
        }
        Key {
            revision: hub.revision(),
            organization: organization.finish(),
            changes: hub.changes.generation(),
            scope: self.agents.scope.clone(),
            root: self.editor.root().map(std::path::Path::to_path_buf),
            workspaces: self.state.workspaces.clone(),
            remotes: self.state.agents.hc_workspaces.clone(),
            alerts: self.link.shared.parked_alerts.borrow().clone(),
            palette: Arc::clone(&self.palette),
        }
    }
}
