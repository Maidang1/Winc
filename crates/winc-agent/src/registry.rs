//! 终端注册表：保存当前已知的 `hc` 终端记录，并按序应用快照和增量事件。

use std::collections::BTreeMap;

use crate::Terminal;
use crate::describe;
use crate::protocol::Event;

/// 所有窗口共享的一份终端状态表。
#[derive(Debug, Clone, Default)]
pub struct Registry {
    terminals: BTreeMap<String, Terminal>,
    last_seq: u64,
}

impl Registry {
    /// 创建空注册表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 清空全部终端记录和序号。
    pub fn clear(&mut self) {
        self.terminals.clear();
        self.last_seq = 0;
    }

    /// 当前已应用的最大事件序号。
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    /// 用完整快照替换注册表；返回内容是否发生变化。
    pub fn replace(&mut self, terminals: Vec<Terminal>, seq: u64) -> bool {
        let next: BTreeMap<String, Terminal> = terminals
            .into_iter()
            .map(|t| (t.address.clone(), t))
            .collect();
        self.last_seq = seq;
        if self.terminals == next {
            return false;
        }
        self.terminals = next;
        true
    }

    /// 应用一条事件；返回是否影响了看板需要重绘的内容。
    ///
    /// 序号不高于最近快照或已应用序号的事件（`missed` 除外）会被直接忽略。
    /// 标题变化很频繁，只有在改变显示的任务文字时才返回 `true`。
    pub fn apply(&mut self, event: Event, seq: Option<u64>) -> bool {
        if let Event::Missed {
            seq: snap_seq,
            terminals,
        } = event
        {
            return self.replace(terminals, snap_seq);
        }

        if let Some(s) = seq {
            if self.last_seq > 0 && s <= self.last_seq {
                return false;
            }
            self.last_seq = s;
        }

        match event {
            Event::Created(term) | Event::Restarted(term) => {
                let addr = term.address.clone();
                let changed = self.terminals.get(&addr) != Some(&term);
                self.terminals.insert(addr, term);
                changed
            }
            Event::Finished { address, exit_code } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                let changed = term.live
                    || term.exit_code != exit_code
                    || term.foreground.is_some()
                    || term.status.is_some();
                term.live = false;
                term.exit_code = exit_code;
                term.foreground = None;
                term.status = None;
                changed
            }
            Event::Removed { address } => self.terminals.remove(&address).is_some(),
            Event::Lost { address } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                let changed = term.foreground.take().is_some();
                term.live = true;
                changed
            }
            Event::Status {
                address,
                status,
                status_ms,
                reported,
            } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                let next_reported = term.reported || reported.unwrap_or(status.is_some());
                let changed = term.status != status
                    || term.status_ms != status_ms
                    || term.reported != next_reported;
                term.reported = next_reported;
                term.status = status;
                term.status_ms = status_ms;
                changed
            }
            Event::Title { address, title } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                if term.title == title {
                    return false;
                }
                let before = describe::task(term);
                term.title = title;
                let after = describe::task(term);
                before != after
            }
            Event::Turn { address, turn } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                let changed = term.turn != turn;
                term.turn = turn;
                changed
            }
            Event::Foreground {
                address,
                foreground,
            } => {
                let Some(term) = self.terminals.get_mut(&address) else {
                    return false;
                };
                let changed = term.foreground != foreground;
                term.foreground = foreground;
                changed
            }
            Event::Missed { .. } => unreachable!("already handled above"),
        }
    }

    /// 按地址查找终端记录。
    #[must_use]
    pub fn get(&self, address: &str) -> Option<&Terminal> {
        self.terminals.get(address)
    }

    /// 遍历全部终端记录。
    pub fn iter(&self) -> impl Iterator<Item = &Terminal> {
        self.terminals.values()
    }

    /// 当前记录的终端总数。
    #[must_use]
    pub fn len(&self) -> usize {
        self.terminals.len()
    }

    /// 是否没有任何记录。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.terminals.is_empty()
    }

    /// 返回底层地址映射。
    #[must_use]
    pub fn terminals(&self) -> &BTreeMap<String, Terminal> {
        &self.terminals
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Message, decode_line, decode_subscribe};
    use crate::{Kind, State};
    use winc_config::Json;

    fn apply_line(reg: &mut Registry, line: &str) -> bool {
        match decode_line(line).unwrap() {
            Message::Event { seq, event } => reg.apply(*event, seq),
            Message::Missed { seq, terminals } => reg.replace(terminals, seq),
            _ => false,
        }
    }

    #[test]
    fn replays_real_hc_0_1_23_transcript_matching_ls() {
        let mut reg = Registry::new();
        let sub = Json::parse(r#"{"channel":null,"seq":0,"terminals":[]}"#).unwrap();
        let (seq, terms) = decode_subscribe(&sub).unwrap();
        reg.replace(terms, seq);
        assert!(reg.is_empty());

        let transcript = [
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"address":"t1","argv":["sh","-c","sleep 1"],"cols":200,"created_ms":1797922364741,"cwd":"/Users/dev/winc","die_with_parent":false,"exit_code":null,"finished_ms":null,"identity":"ghostty 1.3.2-dev","keep":false,"labels":{},"name":"demo","notify":true,"parent":null,"pid":2274,"reason":null,"reported":false,"rm":false,"rows":120,"screen":"exact","signal":null,"state":"live","status":null,"status_ms":null,"template":null,"title":"","turn":0},"seq":1,"terminal":"t1","type":"created"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"address":"t2","argv":["sh","-c","sleep 2"],"cols":200,"created_ms":1797922364806,"cwd":"/Users/dev/winc","die_with_parent":false,"exit_code":null,"finished_ms":null,"identity":"ghostty 1.3.2-dev","keep":false,"labels":{},"name":"lead","notify":true,"parent":null,"pid":2394,"reason":null,"reported":false,"rm":false,"rows":120,"screen":"exact","signal":null,"state":"live","status":null,"status_ms":null,"template":null,"title":"","turn":0},"seq":2,"terminal":"t2","type":"created"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"address":"t3","argv":["sh","-c","sleep 0.2"],"cols":200,"created_ms":1797922364863,"cwd":"/Users/dev/winc","die_with_parent":true,"exit_code":null,"finished_ms":null,"identity":"ghostty 1.3.2-dev","keep":false,"labels":{},"name":"child","notify":true,"parent":"t2","pid":2547,"reason":null,"reported":false,"rm":false,"rows":120,"screen":"exact","signal":null,"state":"live","status":null,"status_ms":null,"template":null,"title":"","turn":0},"seq":3,"terminal":"t3","type":"created"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"argv":["sh","-c","sleep 1"],"cwd":"/Users/dev/winc","name":"bash","pid":2274},"seq":4,"terminal":"t1","type":"foreground"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"title":"my-title"},"seq":5,"terminal":"t1","type":"title"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"records":{},"reported":true,"status":{"app":"claude","kind":"permission","state":"blocked"},"status_ms":1797922365708},"seq":6,"terminal":"t1","type":"status"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"turn":2},"seq":7,"terminal":"t1","type":"turn"}}"#,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"exit_code":0,"finished_ms":1797922365247,"reason":"exited","signal":null},"seq":8,"terminal":"t3","type":"finished"}}"#,
        ];
        for line in transcript {
            assert!(apply_line(&mut reg, line));
        }

        // 与 `hc ls --all --json` 结果核对
        let t1 = reg.get("t1").unwrap();
        assert!(t1.live);
        assert!(t1.reported);
        assert_eq!(t1.name.as_deref(), Some("demo"));
        assert_eq!(t1.state(), State::Blocked(Some(Kind::Permission)));
        assert_eq!(t1.turn, 2);
        assert_eq!(t1.title, "my-title");

        let t2 = reg.get("t2").unwrap();
        assert!(t2.live);
        assert_eq!(t2.name.as_deref(), Some("lead"));

        let t3 = reg.get("t3").unwrap();
        assert!(!t3.live);
        assert_eq!(t3.exit_code, Some(0));
        assert_eq!(t3.parent.as_deref(), Some("t2"));
        assert!(t3.foreground.is_none());

        // removed 删除记录
        assert!(apply_line(
            &mut reg,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{},"seq":9,"terminal":"t3","type":"removed"}}"#
        ));
        assert!(reg.get("t3").is_none());
        assert_eq!(reg.len(), 2);

        // lost 仍算存活，清除前台进程
        assert!(apply_line(
            &mut reg,
            r#"{"jsonrpc":"2.0","method":"event","params":{"data":{},"seq":10,"terminal":"t1","type":"lost"}}"#
        ));
        let t1 = reg.get("t1").unwrap();
        assert!(t1.live);
        assert!(t1.foreground.is_none());
    }

    #[test]
    fn missed_replaces_snapshot_and_drops_stale_events() {
        let mut reg = Registry::new();
        let missed = r#"{"jsonrpc":"2.0","method":"missed","params":{"seq":50,"terminals":[{"address":"t7","argv":["claude"],"cwd":"/repo","state":"live","created_ms":10,"reported":true,"status":{"app":"claude","state":"working"},"turn":3}]}}"#;
        assert!(apply_line(&mut reg, missed));
        assert_eq!(reg.last_seq(), 50);
        assert_eq!(reg.len(), 1);

        let stale = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":49,"terminal":"t7","type":"title","data":{"title":"old"}}}"#;
        assert!(!apply_line(&mut reg, stale));
        assert_eq!(reg.get("t7").unwrap().title, "");

        let stale_eq = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":50,"terminal":"t7","type":"title","data":{"title":"same"}}}"#;
        assert!(!apply_line(&mut reg, stale_eq));

        let fresh = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":51,"terminal":"t7","type":"title","data":{"title":"new"}}}"#;
        assert!(apply_line(&mut reg, fresh));
        assert_eq!(reg.get("t7").unwrap().title, "new");
    }

    #[test]
    fn title_event_only_marks_changed_when_display_changes() {
        let mut reg = Registry::new();
        let created = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":1,"terminal":"t1","type":"created","data":{"address":"t1","argv":["claude","fix wrap"],"cwd":"/repo","state":"live","created_ms":10,"reported":true,"status":{"app":"claude","state":"working","title":"status title"},"title":"a","turn":0}}}"#;
        assert!(apply_line(&mut reg, created));

        // 启动参数里的任务优先级更高，标题变化不影响显示
        let title_hidden = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":2,"terminal":"t1","type":"title","data":{"title":"spinner frame 1"}}}"#;
        assert!(!apply_line(&mut reg, title_hidden));
        assert_eq!(reg.get("t1").unwrap().title, "spinner frame 1");

        // 没有启动任务和 status.title 时，标题变化会影响显示
        let created2 = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":3,"terminal":"t2","type":"created","data":{"address":"t2","argv":["zsh"],"cwd":"/repo","state":"live","created_ms":10,"reported":false,"title":"old","turn":0}}}"#;
        assert!(apply_line(&mut reg, created2));
        let title_shown = r#"{"jsonrpc":"2.0","method":"event","params":{"seq":4,"terminal":"t2","type":"title","data":{"title":"new"}}}"#;
        assert!(apply_line(&mut reg, title_shown));

        // 只换了开头的转圈符号：显示不变
        for (seq, title, changed) in [(5, "⠂ job", true), (6, "⠐ job", false), (7, "✳ job", false)] {
            let line = format!(
                r#"{{"jsonrpc":"2.0","method":"event","params":{{"seq":{seq},"terminal":"t2","type":"title","data":{{"title":"{title}"}}}}}}"#
            );
            assert_eq!(apply_line(&mut reg, &line), changed, "{title}");
        }
    }
}
