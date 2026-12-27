//! 基准（`cargo xtask bench`）：构建 release，测启动时间、空载内存和滚动帧耗时，对照预算。

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::samples::{samples, samples_dir};
use crate::{build_release, root};

/// 从外部启动进程到呈现文件首帧的启动预算（毫秒）。
///
/// 取自调参：把各样本文件的实测启动中位数向上整到 200 ms，超出即视为启动变慢。
/// 作用范围是 `bench` 对启动中位数的判定；样本或构建方式变化后需重新标定。
const BUDGET_STARTUP_MS: f64 = 200.0;
/// 空载物理内存预算（MB）。
///
/// 取自调参：各样本文件空载时的物理内存为 40–48 MB（M4 Pro，2× 缩放，120 Hz 显示器）。
/// 作用范围是 `bench` 对空载物理内存的判定；样本或缓存策略变化后需重新标定。
const BUDGET_IDLE_MB: f64 = 50.0;
/// 滚动单帧耗时的 p95 预算（毫秒）。
///
/// 取 120 Hz 下一帧间隔（8.3 ms）的四分之一，其余时间留给同一帧内的输入处理与合成器。
/// 各样本文件实测的 p95 为 1.0–1.6 ms（M4 Pro）。
const BUDGET_SCROLL_P95_MS: f64 = 2.0;
/// 一次按键从处理到出帧的 p95 耗时预算（毫秒），用于 Vim 模式的按键与编辑区的键入。
///
/// 取 120 Hz 下一帧间隔（8.3 ms）的一半：按键的处理与随后一帧的绘制在同一个刷新周期内完成。
const BUDGET_KEY_P95_MS: f64 = 4.0;

/// Markdown 预览滚动单帧耗时的 p95 预算（毫秒）。
///
/// 预览按比例字体排版，每帧绘制的文字与图形多于等宽的代码区，预算高于 [`BUDGET_SCROLL_P95_MS`]。
/// 本仓库的 `README.md` 实测 p95 为 1.6–1.9 ms（M4 Pro）。
const BUDGET_PREVIEW_P95_MS: f64 = 3.0;

/// 跑一遍全部基准，返回所有指标是否都在预算内。
///
/// # Errors
///
/// 构建 release、生成样本或启动被测程序失败时返回错误描述。
pub fn bench(runs: usize) -> Result<bool, String> {
    build_release(&[])?;

    samples().map_err(|e| e.to_string())?;

    let exe = root()
        .join("target/release")
        .join(if cfg!(windows) { "plyra.exe" } else { "plyra" });
    let dir = samples_dir();
    let large = dir.join("large.rs");
    let mut ok = true;

    println!();
    println!("{:<34} {:>10} {:>10}  结果", "指标", "实测", "预算");

    let mut startup = Vec::with_capacity(runs);
    for _ in 0..runs {
        startup.push(startup_once(&exe, &large)?);
        std::thread::sleep(Duration::from_millis(200));
    }
    ok &= report_startup("large.rs", &mut startup);

    for name in ["huge.txt", "huge.rs"] {
        let path = dir.join(name);
        let mut times: Vec<f64> = (0..5)
            .map(|_| startup_once(&exe, &path))
            .collect::<Result<_, _>>()?;
        ok &= report_startup(name, &mut times);
    }

    // 旧口径的 P95 预算保持不变。完整帧和输入延迟单独判定。
    for (mode, name, label, budget) in [
        ("scroll", "large.rs", "滚动", Some(BUDGET_SCROLL_P95_MS)),
        ("scroll", "huge.txt", "滚动", Some(BUDGET_SCROLL_P95_MS)),
        ("scroll", "huge.rs", "滚动", Some(BUDGET_SCROLL_P95_MS)),
        ("vim", "large.rs", "Vim 按键到出帧", Some(BUDGET_KEY_P95_MS)),
        ("typing", "large.rs", "键入到出帧", Some(BUDGET_KEY_P95_MS)),
        ("live-typing", "long.md", "预览中键入到出帧", None),
        ("live-moves", "README.md", "预览中移动光标出帧", None),
        (
            "preview",
            "README.md",
            "预览滚动",
            Some(BUDGET_PREVIEW_P95_MS),
        ),
        (
            "preview",
            "long-x4.md",
            "预览滚动",
            Some(BUDGET_PREVIEW_P95_MS),
        ),
        ("live-typing", "long-x4.md", "预览中键入到出帧", None),
    ] {
        let path = if name == "README.md" {
            root().join(name)
        } else {
            dir.join(name)
        };
        let output = frame_run(&exe, &path, mode)?;
        let metric = |key| measurement(&output, key);
        let p50 = metric("p50_ms")?;
        let p95 = metric("p95_ms")?;
        println!("{:<34} {p50:>8.2}ms", format!("{label} p50（{name}）"));
        if let Some(limit) = budget {
            ok &= report(&format!("{label} p95（{name}）"), p95, limit, "ms");
        } else {
            println!(
                "{:<34} {p95:>8.2}ms",
                format!("{label} p95（{name}，仅供参考）")
            );
        }
        println!(
            "  原口径最大 {:.2}ms（第 {} 帧）",
            metric("max_ms")?,
            metric("max_frame")?
        );
        ok &= report_timings(&output, mode).map_err(|e| format!("{mode} {name}：{e}"))?;
    }

    // 快速转动鼠标滚轮：帧间隔、画面落后于滚轮的格数、最后一格之后画面停止的耗时。只列出，
    // 不对照预算。
    let wheel = frame_run(&exe, &large, "wheel")?;
    measurement(&wheel, "wheel_frames")?;
    for (name, key, unit) in [
        (
            "滚轮帧间隔 p50（large.rs，仅供参考）",
            "interval_p50_ms",
            "ms",
        ),
        (
            "滚轮帧间隔 p95（large.rs，仅供参考）",
            "interval_p95_ms",
            "ms",
        ),
        (
            "滚轮落后 p95（large.rs，仅供参考）",
            "lag_p95_notches",
            "格",
        ),
        (
            "滚轮落后最大（large.rs，仅供参考）",
            "lag_max_notches",
            "格",
        ),
        ("滚轮停下后到位（large.rs，仅供参考）", "settle_ms", "ms"),
    ] {
        let value = field(&wheel, key).unwrap_or(f64::NAN);
        println!("{name:<34} {value:>8.2}{unit}");
    }

    ok &= report_timings(&wheel, "wheel")?;

    // 分帧完成的任务：大文件查找（每帧一个时间片）、跳到末尾后推算高亮。只列出，不对照预算。
    for (name, mode, file) in [
        (
            "查找不存在的词（huge.txt，仅供参考）",
            "find:zqxjwv",
            "huge.txt",
        ),
        (
            "跳到末尾推算高亮（large.rs，仅供参考）",
            "highlight",
            "large.rs",
        ),
    ] {
        let (ms, frames) = progress_once(&exe, &dir.join(file), mode)?;
        println!("{name:<34} {ms:>8.1}ms  {frames:.0} 帧");
    }

    for name in ["large.rs", "minified.js", "huge.txt", "huge.rs"] {
        if let Some((footprint, rss)) = memory_once(&exe, &dir.join(name), "idle")? {
            ok &= report(
                &format!("空载物理内存（{name}）"),
                footprint,
                BUDGET_IDLE_MB,
                "MB",
            );
            println!("{:<34} {:>8.0}MB", format!("RSS（{name}，仅供参考）"), rss);
        }
    }

    // 打开本仓库后在全部文件中搜索、建立 ⌘P 的文件表：仓库会变大，只列出，不对照预算。
    for (name, mode) in [
        ("搜索「fn」后物理内存（本仓库，仅供参考）", "search:fn"),
        ("建好 ⌘P 文件表后物理内存（本仓库，仅供参考）", "picker"),
    ] {
        if let Some((footprint, _)) = memory_once(&exe, &root(), mode)? {
            println!("{name:<34} {footprint:>8.1}MB");
        }
    }

    println!();
    println!(
        "{}",
        if ok {
            "全部达标"
        } else {
            "有指标超出预算"
        }
    );
    Ok(ok)
}

/// 保留启动预算原有的上中位数。P95 同启动诊断脚本，最近秩法，5 次时即最大值。
fn startup_stats(times: &mut [f64]) -> (f64, f64) {
    times.sort_by(f64::total_cmp);
    let n = times.len();
    (times[n / 2], times[(95 * n).div_ceil(100) - 1])
}

fn report_startup(name: &str, times: &mut [f64]) -> bool {
    let runs = times.len();
    let (median, p95) = startup_stats(times);
    let pass = report(
        &format!("启动中位数（{runs} 次，{name}）"),
        median,
        BUDGET_STARTUP_MS,
        "ms",
    );
    println!(
        "{:<34} {p95:>8.2}ms",
        format!("启动 p95（{runs} 次，{name}，仅供参考）")
    );
    pass
}

fn report(name: &str, value: f64, budget: f64, unit: &str) -> bool {
    let pass = value <= budget;
    println!(
        "{name:<34} {value:>8.1}{unit} {budget:>8.0}{unit}  {}",
        if pass { "✓" } else { "✗ 超出" }
    );
    pass
}

fn epoch_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// 返回从 plyra 的输出里取到的 `WINC <key>=<value>` 中的数值。
fn field(output: &str, key: &str) -> Option<f64> {
    output
        .split_whitespace()
        .find_map(|w| w.strip_prefix(key)?.strip_prefix('=')?.parse().ok())
}

/// 返回启动被测程序的命令：测量模式为 `mode`（即 `WINC_BENCH` 的值），配置和状态放在
/// `target/samples/home` 里。
///
/// 程序读取用户目录中的配置（见 `winc_config::config_path`）。预算按默认配置标定，开发者自己的
/// 设置（例如显示换行符、平滑滚动）会改变测得的耗时，因此各平台读取用户目录的位置都指向这个目录，
/// 不同机器上的结果才可比较。
fn app(exe: &Path, mode: &str) -> Command {
    let home = samples_dir().join("home");
    let mut command = Command::new(exe);
    command
        .env("WINC_BENCH", mode)
        .env("HOME", &home)
        .env("APPDATA", &home)
        .env("LOCALAPPDATA", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_CACHE_HOME", home.join(".cache"));
    command
}

/// 从外部启动一次 `exe`，返回进程启动到首帧呈现的毫秒数。
///
/// # Errors
///
/// 进程启动失败，或输出里没有首帧时间戳 `first_present_epoch_ms` 时返回错误描述。
fn startup_once(exe: &Path, file: &Path) -> Result<f64, String> {
    let mut command = app(exe, "startup");
    command.arg(file).stderr(Stdio::null());
    let started = epoch_ms();
    let output = command.output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("启动测量失败：{}", output.status));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let present = measurement(&stdout, "first_present_epoch_ms")?;
    Ok(present - started)
}

fn measurement(output: &str, key: &str) -> Result<f64, String> {
    field(output, key)
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or_else(|| format!("plyra 没有输出有效的 {key}"))
}

fn frame_run(exe: &Path, file: &Path, mode: &str) -> Result<String, String> {
    let output = app(exe, mode)
        .arg(file)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!(
            "{mode} {} 测量失败：{}",
            file.display(),
            output.status
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// 按未舍入的计数判定，避免 33.0001 ms 被显示精度掩盖。
fn report_timings(output: &str, mode: &str) -> Result<bool, String> {
    let metric = |key| measurement(output, key);
    let long = metric("over_33_ms")?;
    let slow_inputs = metric("input_over_33_ms")?;
    println!(
        "  准备到提交 {} 帧  p50 {:.2}ms  p95 {:.2}ms  最大 {:.3}ms（第 {} 帧）",
        metric("frame_count")?,
        metric("frame_p50_ms")?,
        metric("frame_p95_ms")?,
        metric("frame_max_ms")?,
        metric("slowest_frame")?
    );
    println!(
        "  >8.33 / >16.67 / >33 ms 帧数  {} / {} / {long}  {}",
        metric("over_8_33_ms")?,
        metric("over_16_67_ms")?,
        if long > 0.0 { "✗ 长帧" } else { "✓" }
    );
    println!(
        "  输入注入到提交 {} 次  p50 {:.2}ms  p95 {:.2}ms  最大 {:.3}ms（第 {} 帧）  >33 ms {slow_inputs} 次  {}",
        metric("input_count")?,
        metric("input_p50_ms")?,
        metric("input_p95_ms")?,
        metric("input_max_ms")?,
        metric("input_max_frame")?,
        if slow_inputs > 0.0 {
            "✗ 输入延迟超出"
        } else {
            "✓"
        }
    );
    if matches!(mode, "preview" | "live-typing" | "live-moves") {
        println!(
            "  首次预览内容就绪 {:.3}ms（第 {} 帧）",
            metric("preview_ready_ms")?,
            metric("preview_ready_frame")?
        );
    }
    Ok(long == 0.0 && slow_inputs == 0.0)
}

/// 以测量模式 `mode`（`find:…`、`highlight`）打开 `file`，返回（做完用的毫秒数，帧数）。
///
/// # Errors
///
/// 进程启动失败，或输出里缺少耗时或帧数时返回错误描述。
fn progress_once(exe: &Path, file: &Path, mode: &str) -> Result<(f64, f64), String> {
    let output = app(exe, mode)
        .arg(file)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let ms = field(&stdout, "progress_ms").ok_or("plyra 没有输出耗时")?;
    let frames = field(&stdout, "progress_frames").ok_or("plyra 没有输出帧数")?;
    Ok((ms, frames))
}

/// 以测量模式 `mode` 打开 `path`，返回三次采样中物理内存居中的一组。
///
/// 返回（物理内存 MB，RSS MB）；不在 macOS 上时返回 `None`。
///
/// # Errors
///
/// 进程启动失败，或 `footprint`、`ps` 的输出无法解析时返回错误描述。
fn memory_once(exe: &Path, path: &Path, mode: &str) -> Result<Option<(f64, f64)>, String> {
    if !cfg!(target_os = "macos") {
        return Ok(None);
    }

    let mut child = app(exe, mode)
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let pid = child.id().to_string();
    let result = memory_samples(&pid);
    let _ = child.kill();
    let _ = child.wait();
    result.map(Some)
}

/// macOS 的备用呈现缓冲在最后一次呈现两秒后才可回收。启动 2.5 秒后开始采样，
/// 每隔 250 毫秒再测一次，避免单次采样恰好落在回收之前。保留同一次采样的 RSS。
fn memory_samples(pid: &str) -> Result<(f64, f64), String> {
    std::thread::sleep(Duration::from_millis(2500));
    let mut samples = [(0_u64, 0_u64); 3];
    for (i, sample) in samples.iter_mut().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(250));
        }
        let footprint = Command::new("footprint")
            .args(["-p", pid, "-f", "bytes"])
            .output()
            .map_err(|e| e.to_string())?;
        let rss = Command::new("ps")
            .args(["-o", "rss=", "-p", pid])
            .output()
            .map_err(|e| e.to_string())?;
        let bytes = String::from_utf8_lossy(&footprint.stdout)
            .split_once("Footprint:")
            .and_then(|(_, rest)| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
            .ok_or("无法解析 footprint 输出")?;
        let rss_kb = String::from_utf8_lossy(&rss.stdout)
            .trim()
            .parse()
            .map_err(|_| "无法解析 ps 输出")?;
        *sample = (bytes, rss_kb);
    }
    samples.sort_by_key(|&(bytes, _)| bytes);
    let (bytes, rss_kb) = samples[1];
    Ok((bytes as f64 / 1_048_576.0, rss_kb as f64 / 1024.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_uses_upper_median_and_nearest_rank_p95() {
        let mut times: Vec<_> = (1..=30).rev().map(f64::from).collect();
        assert_eq!(startup_stats(&mut times), (16.0, 29.0));
        assert_eq!(startup_stats(&mut times[..5]), (3.0, 5.0));
    }

    #[test]
    fn isolated_frame_and_input_spikes_each_fail_the_run() {
        let normal = "WINC frame_count=300 frame_p50_ms=1 frame_p95_ms=1 frame_max_ms=1 slowest_frame=1 \
                      over_8_33_ms=0 over_16_67_ms=0 over_33_ms=0 \
                      input_count=300 input_p50_ms=1 input_p95_ms=1 input_max_ms=1 input_max_frame=1 input_over_33_ms=0";
        assert_eq!(report_timings(normal, "typing"), Ok(true));
        let spike = normal
            .replace(
                "frame_max_ms=1 slowest_frame=1",
                "frame_max_ms=200 slowest_frame=137",
            )
            .replace(
                "over_8_33_ms=0 over_16_67_ms=0 over_33_ms=0",
                "over_8_33_ms=1 over_16_67_ms=1 over_33_ms=1",
            );
        assert_eq!(report_timings(&spike, "typing"), Ok(false));
        let delayed = normal
            .replace("input_max_ms=1", "input_max_ms=200")
            .replace("input_over_33_ms=0", "input_over_33_ms=1");
        assert_eq!(report_timings(&delayed, "typing"), Ok(false));
        assert!(report_timings(normal, "preview").is_err());
        assert!(report_timings("WINC p50_ms=1 p95_ms=1", "typing").is_err());
    }
}
