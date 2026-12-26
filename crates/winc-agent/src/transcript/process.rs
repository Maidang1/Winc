//! 本机进程的查询：启动时间、命令行、工作目录、打开的文件和环境变量。
//!
//! 用来判断终端里的 agent 在哪个会话。macOS 上通过 `ps` 和 `lsof`，Linux 上通过 `ps` 和 `/proc`；
//! Windows 上没有对应的办法，查询结果为空。

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

/// 一个进程。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Proc {
    pub(super) pid: u32,
    pub(super) parent: u32,
    /// 启动时刻，毫秒，误差约一秒。
    pub(super) started: i64,
    /// 命令行，各参数以空格相连。
    pub(super) command: String,
}

/// 一个进程的工作目录和打开的文件。
#[derive(Debug, Clone, Default)]
pub(super) struct Files {
    pub(super) cwd: Option<PathBuf>,
    pub(super) open: Vec<PathBuf>,
}

/// 某一时刻的全部进程；文件和环境变量用到时再查。
#[derive(Debug, Default)]
pub(super) struct Procs {
    pub(super) list: Vec<Proc>,
    pub(super) files: HashMap<u32, Files>,
    pub(super) env: HashMap<u32, String>,
    live: bool,
}

pub(super) fn now_ms() -> i64 {
    (SystemTime::now().duration_since(UNIX_EPOCH)).map_or(0, |d| d.as_millis() as i64)
}

/// 运行查询命令，返回标准输出；个别进程已经退出时命令会报错，但其余结果仍然有用。
fn output(program: &str, args: &[&str]) -> String {
    if cfg!(windows) {
        return String::new();
    }
    Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

impl Procs {
    /// 读取现在的进程列表。
    pub(super) fn now() -> Self {
        let text = output("ps", &["-axww", "-o", "pid=,ppid=,etime=,command="]);
        Self {
            list: parse_ps(&text, now_ms()),
            live: true,
            ..Self::default()
        }
    }

    pub(super) fn get(&self, pid: u32) -> Option<&Proc> {
        self.list.iter().find(|p| p.pid == pid)
    }

    /// `pid` 和它的全部后代，由近及远。
    pub(super) fn tree(&self, pid: u32) -> Vec<u32> {
        let mut out = vec![pid];
        let mut at = 0;
        while let Some(&parent) = out.get(at) {
            for p in &self.list {
                if p.parent == parent && !out.contains(&p.pid) {
                    out.push(p.pid);
                }
            }
            at += 1;
        }
        out
    }

    /// 查好 `pids` 的工作目录和打开的文件，供 [`Self::files_of`] 使用。
    pub(super) fn look(&mut self, pids: &[u32]) {
        if !self.live || pids.is_empty() {
            return;
        }
        if cfg!(target_os = "linux") {
            for &pid in pids {
                self.files.insert(pid, linux_files(pid));
            }
            return;
        }
        let list: Vec<String> = pids.iter().map(u32::to_string).collect();
        let list = list.join(",");
        let args = ["-n", "-P", "-a", "-p", &list, "-d", "cwd,0-999", "-Fpfn"];
        self.files.extend(parse_lsof(&output("lsof", &args)));
    }

    pub(super) fn files_of(&self, pid: u32) -> Option<&Files> {
        self.files.get(&pid)
    }

    /// 进程 `pid` 的环境变量 `name`；值里有空格时在 macOS 上只能得到前一段。
    pub(super) fn env(&mut self, pid: u32, name: &str) -> Option<String> {
        if self.live && !self.env.contains_key(&pid) {
            let text = if cfg!(target_os = "linux") {
                std::fs::read(format!("/proc/{pid}/environ"))
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default()
            } else {
                let pid = pid.to_string();
                output("ps", &["-wwE", "-o", "command=", "-p", &pid]).replace(' ', "\0")
            };
            self.env.insert(pid, text);
        }
        let text = self.env.get(&pid)?;
        let value = (text.split('\0')).find_map(|v| v.strip_prefix(name)?.strip_prefix('='))?;
        let value = value.trim();
        (!value.is_empty()).then(|| value.to_owned())
    }
}

fn linux_files(pid: u32) -> Files {
    let open = std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .filter_map(|fd| std::fs::read_link(fd.ok()?.path()).ok())
        .filter(|path| path.is_absolute())
        .collect();
    Files {
        cwd: std::fs::read_link(format!("/proc/{pid}/cwd")).ok(),
        open,
    }
}

/// 解析 `ps -o pid=,ppid=,etime=,command=` 的输出。
fn parse_ps(text: &str, now: i64) -> Vec<Proc> {
    (text.lines())
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(' ')?;
            let (parent, rest) = rest.trim_start().split_once(' ')?;
            let (elapsed, command) = rest.trim_start().split_once(' ')?;
            Some(Proc {
                pid: pid.parse().ok()?,
                parent: parent.parse().ok()?,
                started: now - parse_elapsed(elapsed)? * 1000,
                command: command.trim().to_owned(),
            })
        })
        .collect()
}

/// `[[天-]时:]分:秒` → 秒。
fn parse_elapsed(text: &str) -> Option<i64> {
    let (days, clock) = text.split_once('-').unwrap_or(("0", text));
    let mut seconds = 0;
    for part in clock.split(':') {
        seconds = seconds * 60 + part.parse::<i64>().ok()?;
    }
    Some(days.parse::<i64>().ok()? * 86_400 + seconds)
}

/// 解析 `lsof -Fpfn` 的输出：`p` 开头的行是进程号，`f` 是描述符，`n` 是路径。
fn parse_lsof(text: &str) -> HashMap<u32, Files> {
    let mut out: HashMap<u32, Files> = HashMap::new();
    let (mut pid, mut cwd) = (0, false);
    for line in text.lines() {
        let Some((kind, value)) = line.split_at_checked(1) else {
            continue;
        };
        match kind {
            "p" => pid = value.parse().unwrap_or(0),
            "f" => cwd = value == "cwd",
            "n" if pid != 0 && value.starts_with('/') => {
                let files = out.entry(pid).or_default();
                if cwd {
                    files.cwd = Some(value.into());
                } else {
                    files.open.push(value.into());
                }
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ps_and_lsof() {
        let procs = Procs {
            list: parse_ps(
                "    1     0 10-01:02:03 /sbin/launchd\n   42     1    01:05 node /bin/codex  --yolo\n   43    42 00:05 codex\nbad\n",
                1_000_000_000,
            ),
            ..Procs::default()
        };
        assert_eq!(procs.list.len(), 3);
        assert_eq!(procs.get(42).unwrap().started, 1_000_000_000 - 65_000);
        assert_eq!(procs.get(42).unwrap().command, "node /bin/codex  --yolo");
        assert_eq!(
            procs.get(1).unwrap().started,
            1_000_000_000 - (10 * 86_400 + 3723) * 1000
        );
        assert_eq!(procs.tree(42), [42, 43]);

        let files = parse_lsof(
            "p42\nfcwd\nn/Users/me/my app\nf3\nn/tmp/a.jsonl\nf4\nn*:80\np43\nf5\nn/b\n",
        );
        assert_eq!(files[&42].cwd, Some("/Users/me/my app".into()));
        assert_eq!(files[&42].open, [PathBuf::from("/tmp/a.jsonl")]);
        assert_eq!(files[&43].open, [PathBuf::from("/b")]);
    }

    #[test]
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn sees_the_current_process() {
        let me = std::process::id();
        let mut procs = Procs::now();
        assert!((now_ms() - procs.get(me).unwrap().started).abs() < 600_000);
        procs.look(&[me]);
        let cwd = procs.files_of(me).unwrap().cwd.clone().unwrap();
        assert_eq!(
            cwd,
            winc_config::files::canonicalize(std::env::current_dir().unwrap()).unwrap()
        );
        assert!(procs.env(me, "PATH").is_some());
    }
}
