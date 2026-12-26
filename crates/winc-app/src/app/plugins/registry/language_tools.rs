//! Winc 0.4 把内置的语言服务移到了官方插件。市场的第一批旧包只有命令和代码片段，
//! 即使满足版本要求也无法接替这些服务。只为已核对过的旧包选择同一官方仓库的固定归档。
//! 市场条目变化后自动退出这条兼容路径。删除本模块前确认市场已发布全部语言工具。

use super::{Entry, RegistryStatus};
use crate::app::plugins::official;

// DEEIX-AI/winc-plugins 的语言工具提交。按 registry::extract 的文件清单格式校验每个插件，
// 不跟随开发分支，也不从网络接受替代的摘要。
const COMMIT: &str = "d93eced7fc9b4ff8b1fe5162622ebb3e8fc93a83";

struct Release {
    id: &'static str,
    old_version: &'static str,
    old_commit: &'static str,
    old_digest: &'static str,
    version: &'static str,
    digest: &'static str,
}

const RELEASES: &[Release] = &[
    Release {
        id: "winc.c-cpp",
        old_version: "1.1.2",
        old_commit: "59de07c8a1acb460e0d60472d6fc0c2f51077522",
        old_digest: "6f008fa006e0b08430b3a7f8faf5a97194e82a9ae0f35ba21128d60d3fb8d275",
        version: "1.2.0",
        digest: "f67246b82e284a5bb1e48dc7f80b9051f71ddabd073b1f9e269b29e3baee9ecb",
    },
    Release {
        id: "winc.go",
        old_version: "1.1.2",
        old_commit: "59de07c8a1acb460e0d60472d6fc0c2f51077522",
        old_digest: "a999c1bcdfd783517fd82b7acc5ac49c4dc007da0ba0617e5f9122d12cdd3da1",
        version: "1.2.0",
        digest: "e9baaeb86fa63c1a9465848364f5e19f7bac5b8e478b603cc0af6160f4466afd",
    },
    Release {
        id: "winc.javascript",
        old_version: "1.2.0",
        old_commit: "d760c4836f66ac2fede6deb675481aaa3169d22d",
        old_digest: "3099738470203ac533f9ca519399d05229d028a82cf0734aee139f1cdca9ccb3",
        version: "1.3.0",
        digest: "a9cff45ac2b9bbcd7117eccc9c8671d121a307836e284dc0a506a2801945c679",
    },
    Release {
        id: "winc.latex",
        old_version: "1.1.1",
        old_commit: "59de07c8a1acb460e0d60472d6fc0c2f51077522",
        old_digest: "4f92f5879fb8ed7359be5ce0e5bedbb425c662cecf3832c28db3be4a4a0538af",
        version: "1.2.0",
        digest: "9d3d8d5fd238e44c8d2ea2155ebea50aaddef3daf42854860fd20d8cb5806dff",
    },
    Release {
        id: "winc.lua",
        old_version: "1.1.3",
        old_commit: "dd4964cf847a1a80b6c17b461c96508163ea28d6",
        old_digest: "1e6f5b2ab73821a55187079a9186c26af2cf7398b469ada90e43d4f161d41c60",
        version: "1.2.0",
        digest: "2a5667fa6a0cad07d3d683e964f28c8db77f9b442385fdf8f7786d883dbf89ce",
    },
    Release {
        id: "winc.python",
        old_version: "1.3.0",
        old_commit: "0c08b5a255bea09e4eb7d19d6e79b46acd906542",
        old_digest: "bbcd90050116ff93f3432397c3652655102987328719d58c9d2b6cb8a1b8fa10",
        version: "1.4.0",
        digest: "6ecaf6b7ad02e3f941e0b120cd903f5c787fb7ab8a5db0bfeed8df69a29376b3",
    },
    Release {
        id: "winc.rust",
        old_version: "1.1.3",
        old_commit: "728e17134d6362f3502dc0c4cdf1b23673aeb869",
        old_digest: "03e7c20ee7bc86f6e71b301c7be4e67098f65b648ccce64b1334b75ff062d6c4",
        version: "1.2.0",
        digest: "b8d36bf2947d759450afe05b4597973486579c9da46a0cbb6470555b047c381a",
    },
];

/// 自动安装、手动安装和更新必须看到相同的提交、版本与文件摘要。
pub(super) fn select(entry: &mut Entry) {
    if !entry.official
        || entry.identity != official::IDENTITY
        || entry.status != RegistryStatus::Active
        || entry.revoked.contains(COMMIT)
    {
        return;
    }
    let Some(release) = RELEASES.iter().find(|item| {
        entry.id == item.id
            && entry.version == item.old_version
            && entry.commit == item.old_commit
            && entry.digest == item.old_digest
    }) else {
        return;
    };
    if entry.url() != official::REPOSITORY
        || entry.path.strip_prefix("plugins/") != entry.id.strip_prefix("winc.")
    {
        return;
    }
    entry.version = release.version.into();
    entry.commit = COMMIT.into();
    entry.digest = release.digest.into();
    entry.date = "2026-12-25".into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::plugins::registry::parse_index;

    fn index(release: &Release) -> String {
        let Release {
            id,
            old_version,
            old_commit,
            old_digest,
            ..
        } = release;
        let path = id.strip_prefix("winc.").unwrap();
        format!(
            r#"{{"schemaVersion":1,"plugins":[{{
                "id":"{id}","version":"{old_version}","kind":"declarative","status":"active",
                "names":{{}},"descriptions":{{}},
                "source":{{"url":"https://github.com/DEEIX-AI/winc-plugins","official":true,
                    "ownerId":"282221413","repositoryId":"1486748215","path":"plugins/{path}",
                    "commit":"{old_commit}","committedAt":"2026-12-20T00:00:00Z"}},
                "download":{{"type":"github-archive","filesSha256":"{old_digest}",
                    "url":"https://codeload.github.com/DEEIX-AI/winc-plugins/zip/{old_commit}"}}
            }}]}}"#
        )
    }

    #[test]
    fn selects_verified_language_tools_only_for_the_known_archives() {
        for release in RELEASES {
            let raw = index(release);
            let market = parse_index(raw.as_bytes()).unwrap();
            let entry = market.entry(release.id).unwrap();
            assert_eq!(entry.commit, COMMIT);
            assert_eq!(entry.version, release.version);
            assert_eq!(entry.digest, release.digest);
            assert!(winc_config::compare_versions(&entry.version, release.old_version).is_gt());
            assert!(official::is_official(&entry.id));
            assert!(market.entry("winc.qml").is_none());

            for changed in [
                raw.replace(release.old_commit, &"a".repeat(40)),
                raw.replace(release.old_digest, &"b".repeat(64)),
                raw.replace(release.old_version, "9.9.9"),
                raw.replace("1486748215", "11"),
                raw.replace("282221413", "12"),
                raw.replace(r#""plugins/"#, r#""plugins/other-"#),
                raw.replace("active", "deprecated"),
                raw.replace(
                    "\"active\"",
                    &format!(r#""active","blockedCommits":["{COMMIT}"]"#),
                ),
            ] {
                let market = parse_index(changed.as_bytes()).unwrap();
                assert_ne!(market.entry(release.id).unwrap().commit, COMMIT);
            }
        }
    }
}
