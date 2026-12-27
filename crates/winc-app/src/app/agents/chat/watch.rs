//! 每个连接只监视所属文件（含 SQLite WAL）。通知只用于提前唤醒，丢失时仍有定时校验。
use super::*;
use notify::{RecommendedWatcher, RecursiveMode, Watcher as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Subscription {
    _watch: RecommendedWatcher,
    changed: Arc<AtomicBool>,
}

impl Subscription {
    pub(super) fn start(path: &Path, wake: impl Fn() + Send + 'static) -> Option<Self> {
        if !path.is_absolute() || winc_backend::is_remote(path) {
            return None;
        }
        let root = path.parent()?;
        let name = path.file_name()?.to_owned();
        let mut wal = name.clone();
        wal.push("-wal");
        let changed = Arc::new(AtomicBool::new(false));
        let pending = changed.clone();
        let mut watch = RecommendedWatcher::new(
            move |result: notify::Result<notify::Event>| {
                let relevant = result.map_or(true, |e| {
                    !e.kind.is_access()
                        && (e.paths.is_empty()
                            || e.paths
                                .iter()
                                .any(|p| p.file_name().is_some_and(|n| n == name || n == wal)))
                });
                if relevant && !pending.swap(true, Ordering::AcqRel) {
                    wake();
                }
            },
            notify::Config::default().with_follow_symlinks(false),
        )
        .ok()?;
        watch.watch(root, RecursiveMode::NonRecursive).ok()?;
        Some(Self {
            _watch: watch,
            changed,
        })
    }

    pub(super) fn take(&self) -> bool {
        self.changed.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn follows_wal_changes_and_consumes_each_signal_once() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("chat.db");
        std::fs::write(&path, "").unwrap();
        let (tx, rx) = mpsc::channel();
        let watch = Subscription::start(&path, move || {
            let _ = tx.send(());
        })
        .unwrap();
        for _ in 0..15 {
            std::fs::write(tmp.path().join("chat.db-wal"), "message").unwrap();
            if rx.recv_timeout(Duration::from_millis(200)).is_ok() {
                break;
            }
        }
        assert!(watch.take());
        assert!(!watch.take());
    }
}
