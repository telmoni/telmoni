//! The agent commands: found, added, listed and removed.

use super::*;

/// An executable file at `path`, its folders made.
#[cfg(unix)]
fn plant_executable(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// `agent scan` finds an agent on PATH, one Zed unpacked and one Zed took from
// npm, and nothing the registry lists but Zed never installed or that leads
// outside its folder; add, list and remove keep the chosen ids in config.json
// beside the other settings.
#[cfg(unix)]
#[test]
fn agent_commands_find_add_list_and_remove() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("opencode"));
    plant_executable(&bin.join("grok"));
    let path = bin.to_str().unwrap();

    let data = if cfg!(target_os = "macos") {
        sandbox
            .home()
            .join("Library")
            .join("Application Support")
            .join("Zed")
    } else {
        sandbox.home().join(".local").join("share").join("zed")
    };
    let registry = data.join("external_agents").join("registry");
    let build = serde_json::json!({ "cmd": "./claude-agent-acp" });
    let escape = serde_json::json!({ "cmd": "../../outside" });
    let platforms = |build: &serde_json::Value| {
        [
            "darwin-aarch64",
            "darwin-x86_64",
            "linux-aarch64",
            "linux-x86_64",
        ]
        .into_iter()
        .map(|platform| (platform.to_owned(), build.clone()))
        .collect::<serde_json::Map<_, _>>()
    };
    let listed = serde_json::json!({ "agents": [
        { "id": "claude-acp", "name": "Claude Agent",
          "distribution": { "binary": platforms(&build) } },
        { "id": "codex-acp", "name": "Codex",
          "distribution": { "npx": { "package": "@agentclientprotocol/codex-acp@2.13.0" } } },
        { "id": "goose", "name": "goose",
          "distribution": { "binary": platforms(&serde_json::json!({ "cmd": "./goose" })) } },
        { "id": "escape", "name": "Escape",
          "distribution": { "binary": platforms(&escape) } },
        { "id": "../outside", "name": "Bad id",
          "distribution": { "binary": platforms(&build) } },
    ]});
    std::fs::create_dir_all(&registry).unwrap();
    std::fs::write(registry.join("registry.json"), listed.to_string()).unwrap();
    plant_executable(&registry.join("claude-acp/v_0.114.0_aa_bb/claude-agent-acp"));
    plant_executable(&registry.join("outside"));
    plant_executable(&registry.join("escape/v_1.0.0_aa_bb/placeholder"));
    let modules = registry.join("npx/codex-acp/node_modules");
    plant_executable(&modules.join(".bin/codex-acp"));
    let package = modules.join("@agentclientprotocol/codex-acp");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"version":"2.13.0","bin":{"codex-acp":"dist/index.js"}}"#,
    )
    .unwrap();

    let scan = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(scan.status.success(), "{}", stderr(&scan));
    let found = stdout(&scan);
    let rows: Vec<&str> = found
        .lines()
        .filter(|line| line.starts_with("  "))
        .collect();
    assert_eq!(rows.len(), 4, "{found}");
    assert!(
        rows[0].starts_with("  claude-acp  Claude Agent  0.114.0  -  Zed  "),
        "{found}"
    );
    assert!(
        rows[0].ends_with("/claude-acp/v_0.114.0_aa_bb/claude-agent-acp"),
        "{found}"
    );
    assert!(
        rows[1].starts_with("  codex-acp   Codex         2.13.0   -  Zed  "),
        "{found}"
    );
    assert!(
        rows[2].starts_with("  grok-build  Grok Build             -  PATH "),
        "{found}"
    );
    assert!(rows[2].ends_with("/bin/grok agent stdio"), "{found}");
    assert!(
        rows[3].starts_with("  opencode    OpenCode               -  PATH "),
        "{found}"
    );
    assert!(rows[3].ends_with("/bin/opencode acp"), "{found}");

    // A relative PATH entry is the working directory's, and is not searched.
    plant_executable(&sandbox.work().join("goose"));
    let relative = sandbox.run(&["agent", "scan"], &[("PATH", ".")]);
    assert!(
        !stdout(&relative).contains("goose"),
        "{}",
        stdout(&relative)
    );

    let config = sandbox.telmoni_dir().join("config.json");
    let added = sandbox.run(&["agent", "add", "codex-acp"], &[("PATH", path)]);
    assert_eq!(stdout(&added), "✓ Added codex-acp (Codex)\n");
    let again = sandbox.run(&["agent", "add", "codex-acp"], &[("PATH", path)]);
    assert_eq!(stdout(&again), "codex-acp is already added\n");
    let unknown = sandbox.run(&["agent", "add", "goose"], &[("PATH", path)]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(stderr(&unknown).contains("no agent `goose` found on this machine"));

    // Another setting saved afterwards keeps the agents.
    assert!(
        sandbox
            .run(&["config", "set", "output_format", "json"], &[])
            .status
            .success()
    );
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert_eq!(saved["agents"], serde_json::json!(["codex-acp"]));

    let rescan = stdout(&sandbox.run(&["agent", "scan"], &[("PATH", path)]));
    assert!(
        rescan.contains("  codex-acp   Codex         2.13.0   added  Zed  "),
        "{rescan}"
    );

    // Listed with nothing to find it by, the agent is named as gone.
    let list = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        list.contains("  codex-acp  Codex  2.13.0  not usable  Zed  ")
            && list.contains("the agent stopped before it answered"),
        "{list}"
    );
    std::fs::remove_file(modules.join(".bin/codex-acp")).unwrap();
    let gone = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        gone.contains("codex-acp") && gone.contains("no longer found on this machine"),
        "{gone}"
    );

    let removed = sandbox.run(&["agent", "remove", "codex-acp"], &[]);
    assert_eq!(stdout(&removed), "✓ Removed codex-acp\n");
    let twice = sandbox.run(&["agent", "remove", "codex-acp"], &[]);
    assert_eq!(twice.status.code(), Some(1));
    assert!(stderr(&twice).contains("is not one of your agents"));
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    assert!(saved.get("agents").is_none(), "{saved}");
    let empty = stdout(&sandbox.run(&["agent", "list"], &[]));
    assert!(empty.starts_with("No agents added."), "{empty}");
}

// An agent no scan finds is added by naming its command: it is listed as
// the person's own, chatted with, and gone from the file when removed. A
// path that is relative or runs nothing, and an id that is no slug, are
// refused.
#[cfg(unix)]
#[test]
fn an_agent_no_scan_finds_is_added_by_its_command() {
    use support::{Step, chunk, done, expect, opening};
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("elsewhere").join("my-agent");
    let mut steps = vec![support::shell("[ \"$1\" = --stdio ] || exit 8")];
    steps.extend(opening());
    steps.extend([
        expect(r#""text":"hello""#),
        chunk("hi"),
        done(3, "end_turn"),
        Step::UntilInputCloses,
    ]);
    support::plant_agent(&program, &steps);
    let program = program.to_str().unwrap();

    for (args, why) in [
        (
            vec!["agent", "add", "mine", "--command", "my-agent"],
            "--command takes an absolute path",
        ),
        (
            vec!["agent", "add", "mine", "--command", "/nowhere/agent"],
            "is not a program this machine can run",
        ),
        (
            vec!["agent", "add", "My Agent", "--command", program],
            "an agent's id is lowercase letters",
        ),
    ] {
        let refused = sandbox.run(&args, &[]);
        assert_eq!(refused.status.code(), Some(1), "{args:?}");
        assert!(
            stderr(&refused).contains(why),
            "{args:?}: {}",
            stderr(&refused)
        );
    }
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "mine",
            "--command",
            program,
            "--",
            "--stdio",
        ],
        &[],
    );
    assert_eq!(stdout(&added), "✓ Added mine\n", "{}", stderr(&added));
    let listed = stdout(&sandbox.run(&["agent", "list"], &[]));
    assert!(
        listed.contains("  mine  mine  1.0  sign-in unknown  you  ")
            && listed.contains("/my-agent --stdio\n"),
        "{listed}"
    );
    let scanned = stdout(&sandbox.run(&["agent", "scan"], &[]));
    assert!(
        scanned.contains("  mine  mine    added  you  "),
        "{scanned}"
    );

    let out = typed(&sandbox, &["chat"], "", b"hello\n");
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out), "Fake 1.0\nhi\n");

    assert!(
        sandbox
            .run(&["agent", "remove", "mine"], &[])
            .status
            .success()
    );
    let saved: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(sandbox.telmoni_dir().join("config.json")).unwrap(),
    )
    .unwrap();
    assert!(
        saved.get("agents").is_none() && saved.get("agent_commands").is_none(),
        "{saved}"
    );
}

// `agent list` asks each agent what it can do, in the configuration
// directory and not the working one: its sign-in, with the step that fixes
// a signed-out one, and its models and modes; `--json` says the same for a
// script. The account an agent names is shown nowhere.
#[cfg(unix)]
#[test]
fn agent_list_says_what_each_agent_can_do() {
    use support::{asked, offering};
    let sandbox = Sandbox::new();
    let models = offering("sol", &[("sol", "Sol"), ("astra", "Astra")]);
    let mut steps = vec![support::shell("pwd > \"$HOME/asked-in\"")];
    steps.extend(asked("unauthenticated", models));
    let bin = sandbox.root.join("bin");
    support::plant_agent(&bin.join("codex-acp"), &steps);
    let path = bin.to_str().unwrap();
    assert!(
        sandbox
            .run(&["agent", "add", "codex-acp"], &[("PATH", path)])
            .status
            .success()
    );

    let list = sandbox.run(&["agent", "list"], &[("PATH", path)]);
    assert!(list.status.success(), "{}", stderr(&list));
    let said = stdout(&list);
    assert!(
        said.starts_with("Your agents\n  codex-acp  Codex  1.0  not signed in  PATH  "),
        "{said}"
    );
    assert!(
        said.ends_with(
            "      sign in with: codex login\n\
             \x20     models: *Sol, Astra\n\
             \x20     modes: *Ask first, Auto\n"
        ),
        "{said}"
    );
    assert!(!said.contains("example.com"), "{said}");
    let asked_in = std::fs::read_to_string(sandbox.home().join("asked-in")).unwrap();
    assert_eq!(
        std::path::Path::new(asked_in.trim()),
        sandbox.telmoni_dir().as_path()
    );

    let json = sandbox.run(&["agent", "list", "--json"], &[("PATH", path)]);
    assert!(!stdout(&json).contains("example.com"));
    let json: serde_json::Value = serde_json::from_str(&stdout(&json)).unwrap();
    let agent = &json["agents"][0];
    assert_eq!(agent["id"], "codex-acp");
    assert_eq!(agent["signIn"], "signedOut");
    assert_eq!(agent["signInWith"], "codex login");
    assert_eq!(agent["model"], "sol");
    assert_eq!(
        agent["models"][1],
        serde_json::json!({ "id": "astra", "name": "Astra" })
    );
    assert_eq!(agent["modes"][0]["id"], "ask");

    // With none added, JSON is still an object, never prose.
    let empty = Sandbox::new().run(&["agent", "list", "--json"], &[]);
    assert_eq!(stdout(&empty).trim(), "{\n  \"agents\": []\n}");
}
