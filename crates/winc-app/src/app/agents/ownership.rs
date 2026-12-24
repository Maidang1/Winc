//! Agent 终端到工作区的归属规则（设计文档 §6.1）。
//!
//! 1. 沿 `parent` 找到根（防环），使用根的目录；子 agent 跟随根。
//! 2. 目录优先取前台程序的 `cwd`，没有时取启动时的 `cwd`。
//! 3. 匹配最深的工作区目录（比较前规范化）。
//! 4. 不匹配时，查询缓存的 `Git::common_dir` 判断是否属于某个工作区的附属工作树。
//! 5. 确定归属后保持稳定（除非该工作区被移除），避免 `cd` 导致节点在工作区之间跳动。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::time::Duration;
use std::time::Instant;

use winc_agent::{Registry, Terminal};

/// 缓存规范化路径的上限，避免长期运行无限增长。
const CANONICAL_CACHE_MAX: usize = 1024;
/// 规范化失败时的短 TTL（仅非测试环境），避免对缺失路径每帧做磁盘 syscall。
#[cfg(not(test))]
const CANONICAL_NEG_TTL: Duration = Duration::from_secs(2);

/// 规范化路径用于归属比较（带线程局部缓存）；失败时原样返回。
pub(crate) fn canonical(path: &Path) -> PathBuf {
    thread_local! {
        static CACHE: RefCell<HashMap<PathBuf, (PathBuf, Option<Instant>)>> =
            RefCell::new(HashMap::new());
    }
    let now = Instant::now();
    if let Some(hit) = CACHE.with(|cache| {
        let map = cache.borrow();
        let (canon, expiry) = map.get(path)?;
        match expiry {
            None => Some(canon.clone()),
            Some(until) if now < *until => Some(canon.clone()),
            Some(_) => None,
        }
    }) {
        return hit;
    }
    match winc_config::files::canonicalize(path) {
        Ok(canon) => {
            CACHE.with(|cache| {
                let mut map = cache.borrow_mut();
                if map.len() >= CANONICAL_CACHE_MAX {
                    map.clear();
                }
                map.insert(path.to_path_buf(), (canon.clone(), None));
            });
            canon
        }
        Err(_) => {
            #[cfg(not(test))]
            CACHE.with(|cache| {
                let mut map = cache.borrow_mut();
                if map.len() >= CANONICAL_CACHE_MAX {
                    map.clear();
                }
                map.insert(
                    path.to_path_buf(),
                    (path.to_path_buf(), Some(now + CANONICAL_NEG_TTL)),
                );
            });
            path.to_path_buf()
        }
    }
}

/// 沿 `parent` 查找 `term` 所在树的根节点（带防环保护），返回 `(根地址, created_ms, 归属判断目录)`。
pub(crate) fn root_info(term: &Terminal, reg: &Registry) -> (String, u64, PathBuf) {
    let mut visited = HashSet::new();
    let mut cur = term;
    visited.insert(cur.address.as_str());
    while let Some(parent) = cur.parent.as_deref() {
        let Some(p) = reg.get(parent) else {
            break;
        };
        if !visited.insert(p.address.as_str()) {
            break;
        }
        cur = p;
    }
    let dir = cur
        .foreground
        .as_ref()
        .map(|f| f.cwd.clone())
        .unwrap_or_else(|| cur.cwd.clone());
    (cur.address.clone(), cur.created_ms, dir)
}

/// 判断 POSIX 路径 `path` 是否位于 `root` 之下（按路径段边界比较，不做本机磁盘访问）。
pub(crate) fn posix_path_inside(path: &str, root: &str) -> bool {
    let norm_path = winc_config::HcWorkspace::normalized_path(path);
    let norm_root = winc_config::HcWorkspace::normalized_path(root);
    if norm_root == "/" {
        return norm_path.starts_with('/');
    }
    norm_path == norm_root
        || (norm_path.starts_with(&norm_root)
            && norm_path.as_bytes().get(norm_root.len()) == Some(&b'/'))
}

/// 在已保存的 HC 远端工作区中，按同机器 + 最深 POSIX 前缀匹配远端终端根节点的归属。
pub(crate) fn resolve_hc_workspace_owner(
    root_addr: &str,
    cwd: &Path,
    hc_workspaces: &[winc_config::HcWorkspace],
) -> Option<winc_config::HcWorkspace> {
    let machine = winc_agent::machine_of(root_addr)?;
    let cwd_str = cwd.to_string_lossy();
    hc_workspaces
        .iter()
        .filter(|ws| ws.machine == machine && posix_path_inside(&cwd_str, &ws.path))
        .max_by_key(|ws| ws.path.len())
        .cloned()
}

/// 使用预规范化的工作区列表 `(原始路径, 规范化路径)` 解析单个根节点的归属工作区；`None` 表示归入「其他目录」。
pub(crate) fn resolve_owner_canon(
    root_addr: &str,
    created_ms: u64,
    cwd: &Path,
    canon_ws: &[(PathBuf, PathBuf)],
    common_dirs: &HashMap<PathBuf, Option<PathBuf>>,
    sticky: &mut HashMap<(String, u64), PathBuf>,
) -> Option<PathBuf> {
    if winc_agent::machine_of(root_addr).is_some() {
        return None;
    }
    let key = (root_addr.to_owned(), created_ms);

    if let Some(prev) = sticky.get(&key) {
        let canon_prev = canonical(prev);
        if let Some((ws, _)) = canon_ws.iter().find(|(_, c)| *c == canon_prev) {
            return Some(ws.clone());
        }
        sticky.remove(&key);
    }

    let canon_cwd = canonical(cwd);

    // 规则 3：匹配最深的工作区根目录。
    let deepest = canon_ws
        .iter()
        .filter(|(_, c)| canon_cwd.starts_with(c))
        .max_by_key(|(_, c)| c.components().count())
        .map(|(ws, _)| ws.clone());
    if let Some(ws) = deepest {
        sticky.insert(key, ws.clone());
        return Some(ws);
    }

    // 规则 4：通过缓存的 Git common_dir 匹配附属工作树。
    if let Some(Some(cwd_cd)) = common_dirs.get(&canon_cwd) {
        for (ws, cws) in canon_ws {
            if let Some(Some(ws_cd)) = common_dirs.get(cws)
                && ws_cd == cwd_cd
            {
                let chosen = ws.clone();
                sticky.insert(key, chosen.clone());
                return Some(chosen);
            }
        }
    }

    None
}

/// 解析单个根节点的归属工作区；`None` 表示归入「其他目录」。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn resolve_owner(
    root_addr: &str,
    created_ms: u64,
    cwd: &Path,
    workspaces: &[PathBuf],
    common_dirs: &HashMap<PathBuf, Option<PathBuf>>,
    sticky: &mut HashMap<(String, u64), PathBuf>,
) -> Option<PathBuf> {
    let canon_ws: Vec<(PathBuf, PathBuf)> = workspaces
        .iter()
        .map(|ws| (ws.clone(), canonical(ws)))
        .collect();
    resolve_owner_canon(root_addr, created_ms, cwd, &canon_ws, common_dirs, sticky)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_ownership_deepest_worktree_sticky_and_removed() {
        let ws_outer = PathBuf::from("/repos");
        let ws_inner = PathBuf::from("/repos/app");
        let ws_other = PathBuf::from("/other");
        let workspaces = vec![ws_outer.clone(), ws_inner.clone(), ws_other];
        let mut common_dirs = HashMap::new();
        common_dirs.insert(PathBuf::from("/repos/app"), Some(PathBuf::from("/repos/app/.git")));
        common_dirs.insert(
            PathBuf::from("/wt/feature"),
            Some(PathBuf::from("/repos/app/.git")),
        );
        let mut sticky = HashMap::new();

        // 最深匹配
        assert_eq!(
            resolve_owner("t1", 1, Path::new("/repos/app/src"), &workspaces, &common_dirs, &mut sticky),
            Some(ws_inner.clone())
        );
        // 即使之后前台目录 cd 到其他目录，归属保持不变
        assert_eq!(
            resolve_owner("t1", 1, Path::new("/tmp"), &workspaces, &common_dirs, &mut sticky),
            Some(ws_inner.clone())
        );
        // 移除该工作区后，不再粘附在已移除工作区
        let remaining = vec![ws_outer.clone()];
        assert_eq!(
            resolve_owner("t1", 1, Path::new("/tmp"), &remaining, &common_dirs, &mut sticky),
            None
        );

        // 附属工作树通过 common_dir 归入主工作区
        let mut sticky2 = HashMap::new();
        assert_eq!(
            resolve_owner("t2", 2, Path::new("/wt/feature"), &workspaces, &common_dirs, &mut sticky2),
            Some(ws_inner)
        );
    }

    #[test]
    fn remote_terminal_never_matches_local_workspace() {
        let workspaces = vec![PathBuf::from("/repos/app")];
        let common_dirs = HashMap::new();
        let mut sticky = HashMap::new();
        assert_eq!(
            resolve_owner(
                "cage/t9",
                1,
                Path::new("/repos/app"),
                &workspaces,
                &common_dirs,
                &mut sticky
            ),
            None
        );
        assert!(sticky.is_empty());
    }

    #[test]
    fn hc_workspace_ownership_respects_boundary_nesting_and_machine() {
        let workspaces = vec![
            winc_config::HcWorkspace {
                machine: "vps".into(),
                path: "/data/proj".into(),
            },
            winc_config::HcWorkspace {
                machine: "vps".into(),
                path: "/data/proj/sub".into(),
            },
            winc_config::HcWorkspace {
                machine: "cage".into(),
                path: "/".into(),
            },
        ];
        assert!(posix_path_inside("/data/proj", "/data/proj/"));
        assert!(posix_path_inside("/data/proj/src", "/data/proj"));
        assert!(!posix_path_inside("/data/proj2", "/data/proj"));
        assert!(posix_path_inside("/home/cage", "/"));

        assert_eq!(
            resolve_hc_workspace_owner("vps/t1", Path::new("/data/proj/sub/a"), &workspaces)
                .map(|w| w.path),
            Some("/data/proj/sub".into())
        );
        assert_eq!(
            resolve_hc_workspace_owner("vps/t2", Path::new("/data/proj2"), &workspaces),
            None
        );
        assert_eq!(
            resolve_hc_workspace_owner("cage/t9", Path::new("/home/cage"), &workspaces)
                .map(|w| (w.machine, w.path)),
            Some(("cage".into(), "/".into()))
        );
        assert_eq!(
            resolve_hc_workspace_owner("t1", Path::new("/data/proj"), &workspaces),
            None
        );
    }
}
