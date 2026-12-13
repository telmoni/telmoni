use std::collections::BTreeMap;

use anyhow::{Result, anyhow, bail};
use serde_json::Value;

use super::archive::unsupported_archive;
use super::npm::package_name;
use super::types::{Offered, Way};
use super::{environment, inside, is_part, registry_id, strings};
use crate::text;
use crate::transport::{check_reached_from, download_into};

/// The protocol's registry of agents, the one an editor reads.
pub const REGISTRY: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// The largest registry read.
const REGISTRY_MOST: usize = 8 << 20;

/// The registry at `url`, read.
pub async fn registry(url: &str) -> Result<Vec<Offered>> {
    let mut body = Vec::new();
    let origin = download_into(url, REGISTRY_MOST, &mut body).await?;
    let listed: Value = serde_json::from_slice(&body)
        .map_err(|why| anyhow!("reading the agents' registry: {why}"))?;
    if !listed.get("agents").is_some_and(Value::is_array) {
        bail!("the registry has no list of agents");
    }
    Ok(offered_from(&listed, Some(&origin)))
}

/// Registry entries ordered by safe installation ID.
pub fn offered(listed: &Value) -> Vec<Offered> {
    offered_from(listed, None)
}

fn offered_from(listed: &Value, origin: Option<&reqwest::Url>) -> Vec<Offered> {
    let key = platform();
    let musl = cfg!(all(target_os = "linux", target_env = "musl"));
    let mut offered: Vec<Offered> = listed
        .get("agents")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = text(entry, "id").filter(|id| registry_id(id))?;
            let version = text(entry, "version").filter(|v| is_part(v))?;
            let distribution = entry.get("distribution")?;
            let (way, env) = way(distribution, &key, musl, origin);
            Some(Offered {
                id: id.to_owned(),
                name: text(entry, "name").unwrap_or(id).to_owned(),
                version: version.to_owned(),
                way,
                env,
            })
        })
        .collect();
    offered.sort_by(|a, b| a.id.cmp(&b.id));
    // Installation by ID selects the first entry in registry order.
    offered.dedup_by(|a, b| a.id == b.id);
    offered
}

/// A checked build first, needing nothing else; then npm.
fn way(
    distribution: &Value,
    key: &str,
    musl: bool,
    origin: Option<&reqwest::Url>,
) -> (Way, BTreeMap<String, String>) {
    let build = distribution.get("binary").and_then(|binary| {
        if musl && let Some(build) = binary.get(format!("{key}-musl")) {
            return Some(build);
        }
        binary.get(key)
    });
    let unavailable = if let Some(build) = build {
        match checked_build(build, origin) {
            Ok(checked) => return checked,
            Err(why) => why,
        }
    } else if distribution.get("uvx").is_some() {
        Way::Uvx
    } else {
        Way::Elsewhere
    };
    let Some(npx) = distribution.get("npx") else {
        return (unavailable, BTreeMap::new());
    };
    if text(npx, "package").and_then(package_name).is_none() {
        return (Way::Invalid("invalid npm package"), BTreeMap::new());
    }
    if let Some(env) = environment(npx)
        && strings(npx).is_some()
    {
        return (Way::Npm { npx: npx.clone() }, env);
    }
    (Way::Invalid("invalid npm launch settings"), BTreeMap::new())
}

fn checked_build(
    build: &Value,
    origin: Option<&reqwest::Url>,
) -> Result<(Way, BTreeMap<String, String>), Way> {
    let invalid = || Way::Invalid("invalid build");
    let sum = text(build, "sha256").ok_or(Way::Unchecked)?;
    if sum.len() != 64 || !sum.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let archive = text(build, "archive").ok_or_else(invalid)?;
    let url = reqwest::Url::parse(archive).map_err(|_| invalid())?;
    check_reached_from(origin.unwrap_or(&url), &url).map_err(|_| invalid())?;
    if unsupported_archive(&url.path().to_ascii_lowercase()) {
        return Err(Way::Invalid("unsupported archive"));
    }
    let command = text(build, "cmd").and_then(inside).ok_or_else(invalid)?;
    let args = strings(build).ok_or_else(invalid)?;
    let env = environment(build).ok_or_else(invalid)?;
    Ok((
        Way::Build {
            archive: archive.to_owned(),
            sha256: sum.to_ascii_lowercase(),
            command,
            args,
        },
        env,
    ))
}

/// This machine as the registry keys an agent's builds.
fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::json;

    use super::*;

    /// A remote registry cannot list a build served from this machine; a local one can.
    #[test]
    fn a_remote_registry_cannot_name_a_build_here() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let (remote, local) = (
            "https://cdn.example.com/r.json",
            "http://127.0.0.1:8/r.json",
        );
        for (origin, archive, kept) in [
            (remote, "http://127.0.0.1:9/b.tar.gz", false),
            (remote, "https://localhost/b.tar.gz", false),
            (remote, "https://cdn.example.com/b.tar.gz", true),
            (local, "http://127.0.0.1:9/b.tar.gz", true),
        ] {
            let mut distribution = json!({"binary":{"here":{
                "cmd":"agent", "archive":archive, "sha256":"af".repeat(32)
            }}});
            let selected = |d: &Value| way(d, "here", false, Some(&url(origin))).0.label();
            assert_eq!(
                selected(&distribution),
                if kept { "download" } else { "invalid build" }
            );
            distribution["npx"] = json!({"package":"fixture@1.0.0"});
            assert_eq!(
                selected(&distribution),
                if kept { "download" } else { "npm" }
            );
        }
    }

    /// The selected distribution supplies its own environment and arguments.
    #[test]
    fn registry_launch_settings_follow_the_selected_platform() {
        let target = |name: &str| {
            json!({
                "cmd":name, "archive":format!("https://example.com/{name}"), "sha256":"af".repeat(32),
                "env":{"AGENT_TARGET":name}, "args":["acp"]
            })
        };
        let mut distribution = json!({"binary":{
            "linux-x86_64":target("native"), "linux-x86_64-musl":target("musl")
        }});
        for (musl, name) in [(true, "musl"), (false, "native")] {
            let (way, env) = way(&distribution, "linux-x86_64", musl, None);
            assert!(
                matches!(way, Way::Build {command, args, ..} if command == Path::new(name) && args == ["acp"])
            );
            assert_eq!(env.get("AGENT_TARGET").map(String::as_str), Some(name));
        }
        distribution["binary"]
            .as_object_mut()
            .unwrap()
            .remove("linux-x86_64-musl");
        assert!(
            matches!(way(&distribution, "linux-x86_64", true, None).0, Way::Build {command,..} if command == Path::new("native"))
        );
        distribution["binary"]["linux-x86_64"]["archive"] = "https://example.com/build.tar".into();
        assert_eq!(
            way(&distribution, "linux-x86_64", false, None).0.label(),
            "download"
        );
        distribution["binary"]["linux-x86_64"]["archive"] = "https://example.com/disk.dmg".into();
        assert_eq!(
            way(&distribution, "linux-x86_64", false, None).0.label(),
            "unsupported archive"
        );
    }

    /// Unusable binaries yield to npm, and malformed npm metadata is never offered for installation.
    #[test]
    fn catalog_rejects_unusable_downloads_and_npm_settings() {
        let mut distribution = json!({
            "binary":{"linux-x86_64":{"cmd":"agent", "archive":"http://example.com/agent",
                "sha256":"af".repeat(32)}},
            "npx":{"package":"agent@next", "env":{"FROM_NPM":"yes"}}
        });
        let selected = |d: &Value| way(d, "linux-x86_64", false, None);
        let (way, env) = selected(&distribution);
        assert_eq!(way.label(), "npm");
        assert_eq!(env.get("FROM_NPM").map(String::as_str), Some("yes"));
        distribution["npx"]["args"] = json!(["valid", null]);
        assert_eq!(
            selected(&distribution).0.label(),
            "invalid npm launch settings"
        );
        distribution["npx"]["args"] = json!(["acp"]);
        distribution["npx"]["env"] = json!({"INVALID=NAME":"value"});
        assert_eq!(
            selected(&distribution).0.label(),
            "invalid npm launch settings"
        );
        distribution["npx"]["package"] = "./local/agent".into();
        assert_eq!(selected(&distribution).0.label(), "invalid npm package");
        distribution.as_object_mut().unwrap().remove("npx");
        assert_eq!(selected(&distribution).0.label(), "invalid build");
    }

    /// An entry that would lead outside its folder, or has no checksum, is never installed from a build.
    #[test]
    fn the_registry_is_read_warily() {
        let here = platform();
        let listed = json!({ "agents": [
            { "id": "good", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "./a", "sha256": "AB".repeat(32) } } } },
            { "id": "escape", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "../a", "sha256": "ab".repeat(32) } } } },
            { "id": "packed", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.gz", "cmd": "./a", "sha256": "ab".repeat(32) } } } },
            { "id": "bare", "version": "1.0.0", "distribution": { "binary": { here.clone(): {
                "archive": "https://example.com/a.tar.gz", "cmd": "./a" } } } },
            { "id": "both", "version": "1.0.0", "distribution": {
                "binary": { here: { "archive": "https://example.com/a.tar.gz", "cmd": "./a" } },
                "npx": { "package": "both@1.0.0" } } },
            { "id": "elsewhere", "version": "1.0.0", "distribution": { "binary": { "other-os": {
                "archive": "https://example.com/a.tar.gz", "cmd": "./a", "sha256": "ab".repeat(32) } } } },
            { "id": "python", "version": "1.0.0", "distribution": { "uvx": { "package": "python==1.0.0" } } },
            { "id": "good", "version": "2.0.0", "distribution": { "npx": { "package": "good@2" } } },
            { "id": "../up", "version": "1.0.0", "distribution": {} },
            { "id": "con", "version": "1.0.0", "distribution": {} },
            { "id": "long", "version": format!("1.0.{}", "1".repeat(252)), "distribution": {} },
            { "id": "dots", "version": "../1", "distribution": {} },
        ] });
        let ways: Vec<_> = offered(&listed)
            .into_iter()
            .map(|agent| (agent.id, agent.way.label()))
            .collect();
        assert_eq!(
            ways,
            [
                ("bare".to_owned(), "no checksum"),
                ("both".to_owned(), "npm"),
                ("elsewhere".to_owned(), "not for this machine"),
                ("escape".to_owned(), "invalid build"),
                ("good".to_owned(), "download"),
                ("packed".to_owned(), "unsupported archive"),
                ("python".to_owned(), "uvx only"),
            ]
        );
    }
}
