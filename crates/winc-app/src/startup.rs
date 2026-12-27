//! 启动文件预读与分段计时。配合 WINC_BENCH=startup 设置 WINC_STARTUP_TRACE=1，
//! stderr 每行输出阶段边界、距 run 入口的微秒数和当前线程累计 CPU 微秒数。
//! fonts_*、file_* 分别来自后台线程，只能在各自的起止点之间相减。

use std::sync::OnceLock;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use winc_editor::Editor;

pub(crate) type FileLoader = std::thread::JoinHandle<winc_editor::LoadedFile>;

/// 把普通本机文件的读取、解码与 AppKit 初始化重叠。大文件仍由窗口异步读取，
/// 远端保持界面线程的禁止阻塞语义。创建线程失败时沿用原来的同步路径。
pub(crate) fn preload(editor: &mut Editor) -> Option<FileLoader> {
    let path = editor.active()?.path.as_deref()?;
    if winc_editor::opens_as_large(path) {
        return None;
    }
    if cfg!(target_os = "macos") && !winc_backend::is_remote(path) {
        let job = editor.begin_load(editor.active?)?;
        if let Ok(worker) = std::thread::Builder::new()
            .name("winc-file-load".to_owned())
            .spawn(move || {
                mark("file_start");
                let loaded = job.run();
                mark("file_end");
                loaded
            })
        {
            return Some(worker);
        }
    }
    editor.load_active();
    None
}

/// 在 App::new 使用文档和字体度量之前换入内容。文档本身始终留在界面线程。
pub(crate) fn finish_preload(editor: &mut Editor, loader: Option<FileLoader>) {
    if let Some(worker) = loader {
        mark("file_join");
        let loaded = worker
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        mark("accept_start");
        editor.finish_load(loaded);
        mark("accept_end");
    }
}

static START: OnceLock<Instant> = OnceLock::new();

pub(crate) fn begin() {
    let start = Instant::now();
    if std::env::var_os("WINC_STARTUP_TRACE").as_deref() == Some("1".as_ref())
        && std::env::var_os("WINC_BENCH").as_deref() == Some("startup".as_ref())
    {
        // 仅跨进程对齐使用系统时间，阶段差值均用单调时钟。
        let epoch = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let _ = START.set(start);
        eprintln!(
            "WINC_START epoch_us {}",
            epoch.saturating_sub(start.elapsed()).as_micros()
        );
        mark("entry");
    }
}

#[inline]
pub(crate) fn mark(name: &str) {
    if let Some(start) = START.get() {
        eprintln!(
            "WINC_START {name} {} {}",
            start.elapsed().as_micros(),
            thread_cpu_us()
        );
    }
}

#[cfg_attr(target_os = "macos", allow(unsafe_code))]
fn thread_cpu_us() -> i64 {
    #[cfg(target_os = "macos")]
    {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: time 是有效且可写的 timespec，失败时不使用返回值。
        if unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &raw mut time) } == 0 {
            return time.tv_sec * 1_000_000 + time.tv_nsec / 1_000;
        }
    }
    -1
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn preload_finishes_only_the_active_file_before_layout() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("first.rs");
        std::fs::write(&path, "fn main() {}").unwrap();
        let mut editor = Editor::default();
        let other = editor.open_tab(&dir.path().join("other.rs"));
        let active = editor.open_tab(&path);
        let id = editor.documents[active].id;
        let loader = preload(&mut editor);
        assert!(loader.is_some());
        assert!(editor.documents[active].is_pending());
        finish_preload(&mut editor, loader);
        let doc = editor.active().unwrap();
        assert_eq!(doc.id, id);
        assert_eq!(doc.text().rope().unwrap().to_string(), "fn main() {}");
        assert!(editor.documents[other].is_pending());
        assert!(preload(&mut editor).is_none());
    }

    #[test]
    fn large_files_stay_pending_until_the_window_loads_them() {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(winc_search::LARGE_FILE + 1).unwrap();
        let mut editor = Editor::default();
        editor.open_tab(file.path());
        assert!(preload(&mut editor).is_none());
        assert!(editor.active().unwrap().is_pending());
    }
}
