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

/// Scan resolves valid fixtures and added IDs survive other config edits.
#[cfg(unix)]
#[test]
fn agent_commands_find_add_list_and_remove() {
    let sandbox = Sandbox::new();
    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("opencode"));
    plant_executable(&bin.join("grok"));
    let path = bin.to_str().unwrap();

    let installed = sandbox.telmoni_dir().join("agents");
    let manifest = |id: &str, name: &str, version: &str, command: &str| {
        std::fs::create_dir_all(installed.join(id)).unwrap();
        let manifest = serde_json::json!({
            "name": name, "version": version, "command": command, "args": [],
        });
        std::fs::write(installed.join(id).join("agent.json"), manifest.to_string()).unwrap();
    };
    manifest(
        "claude-acp",
        "Claude Agent",
        "0.114.0",
        "0.114.0/claude-agent-acp",
    );
    plant_executable(&installed.join("claude-acp/0.114.0/claude-agent-acp"));
    manifest(
        "codex-acp",
        "Codex",
        "2.13.0",
        "2.13.0/node_modules/.bin/codex-acp",
    );
    let modules = installed.join("codex-acp/2.13.0/node_modules");
    plant_executable(&modules.join(".bin/codex-acp"));
    manifest("escape", "Escape", "1.0.0", "../../outside");
    plant_executable(&sandbox.telmoni_dir().join("outside"));
    manifest("Bad_Id", "Bad id", "1.0.0", "1.0.0/bad");
    plant_executable(&installed.join("Bad_Id/1.0.0/bad"));
    plant_executable(&installed.join("goose/1.0.0/goose"));

    let scan = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(scan.status.success(), "{}", stderr(&scan));
    let found = stdout(&scan);
    let rows: Vec<&str> = found
        .lines()
        .filter(|line| line.starts_with("  "))
        .collect();
    assert_eq!(rows.len(), 4, "{found}");
    assert!(
        rows[0].starts_with("  claude-acp  Claude Agent  0.114.0  -  registry  "),
        "{found}"
    );
    assert!(
        rows[0].ends_with("/agents/claude-acp/0.114.0/claude-agent-acp"),
        "{found}"
    );
    assert!(
        rows[1].starts_with("  codex-acp   Codex         2.13.0   -  registry  "),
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
        rescan.contains("  codex-acp   Codex         2.13.0   added  registry  "),
        "{rescan}"
    );

    // Listed with nothing to find it by, the agent is named as gone.
    let list = stdout(&sandbox.run(&["agent", "list"], &[("PATH", path)]));
    assert!(
        list.contains("  codex-acp  Codex  2.13.0  not usable  registry  ")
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
    assert!(empty.contains("telmoni agent registry lists"), "{empty}");
}

/// `agent registry` and `agent install` have their own help, and a bare install is a usage error.
#[test]
fn agent_registry_and_install_have_distinct_usage() {
    let sandbox = Sandbox::new();
    let help = stdout(&sandbox.run(&["agent", "--help"], &[]));
    assert!(
        help.contains("registry") && help.contains("List the agents in the ACP registry"),
        "{help}"
    );
    let bare = sandbox.run(&["agent", "install"], &[]);
    assert_eq!(bare.status.code(), Some(2));
    assert!(bare.stdout.is_empty());
    assert!(stderr(&bare).contains("<ID>"), "{}", stderr(&bare));
    let install_help = stdout(&sandbox.run(&["agent", "install", "--help"], &[]));
    assert!(
        install_help.contains("as `telmoni agent registry` lists it"),
        "{install_help}"
    );
}

/// Chat uses the installed worker, and explicit and PATH choices override that copy in order.
#[cfg(unix)]
#[test]
fn a_registry_install_is_added_and_respects_discovery_order() {
    let sandbox = Sandbox::new();
    install_stand_in(&sandbox, hello_agent());
    let chat = typed(&sandbox, &["chat"], "", b"hello\n");
    assert!(chat.status.success(), "{}", stderr(&chat));
    assert_eq!(stdout(&chat), "Fake 1.0\nhi there\n");

    let bin = sandbox.root.join("bin");
    plant_executable(&bin.join("opencode"));
    let path = bin.to_str().unwrap();
    let from_path = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(stdout(&from_path).contains("added  PATH"));
    let custom = sandbox.root.join("custom");
    plant_executable(&custom);
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "opencode",
            "--command",
            custom.to_str().unwrap(),
        ],
        &[("PATH", path)],
    );
    assert!(added.status.success(), "{}", stderr(&added));
    let by_hand = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(stdout(&by_hand).contains("added  you"));
    let path_to_config = sandbox.telmoni_dir().join("config.json");
    let mut config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path_to_config).unwrap()).unwrap();
    let mut invalid = config.clone();
    invalid["agent_commands"][0]["args"] = serde_json::json!(["bad\0argument"]);
    std::fs::write(&path_to_config, invalid.to_string()).unwrap();
    let fallback = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(fallback.status.success(), "{}", stderr(&fallback));
    assert!(stdout(&fallback).contains("added  PATH"));

    let commands = config["agent_commands"].as_array_mut().unwrap();
    commands.extend_from_within(..);
    std::fs::write(&path_to_config, config.to_string()).unwrap();
    let repeated = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert_eq!(stdout(&repeated).matches("  opencode ").count(), 1);

    std::fs::remove_file(custom).unwrap();
    let candidate = bin.join("opencode");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&candidate, std::fs::Permissions::from_mode(0o601)).unwrap();
    let can_run = std::process::Command::new(&candidate).status().is_ok();
    let source = if can_run { "PATH" } else { "registry" };
    let fallback = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(stdout(&fallback).contains(&format!("added  {source}")));
    std::fs::remove_file(candidate).unwrap();
    let installed = sandbox.run(&["agent", "scan"], &[("PATH", path)]);
    assert!(stdout(&installed).contains("added  registry"));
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
    let mut steps = vec![support::shell(
        r#"[ "$1" = --stdio ] && [ "$2" = tmc_display_fixture ] || exit 8"#,
    )];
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
    let unknown = sandbox.run(&["agent", "remove", "tmc_display_fixture"], &[]);
    assert_eq!(unknown.status.code(), Some(1));
    assert!(!stderr(&unknown).contains("tmc_display_fixture"));
    assert!(stderr(&unknown).contains("<redacted>"));
    let added = sandbox.run(
        &[
            "agent",
            "add",
            "mine",
            "--command",
            program,
            "--",
            "--stdio",
            "tmc_display_fixture",
        ],
        &[],
    );
    assert_eq!(stdout(&added), "✓ Added mine\n", "{}", stderr(&added));
    let listed = stdout(&sandbox.run(&["agent", "list"], &[]));
    assert!(
        listed.contains("  mine  mine  1.0  sign-in unknown  you  ")
            && listed.contains("/my-agent --stdio <redacted>\n"),
        "{listed}"
    );
    assert!(!listed.contains("tmc_display_fixture"));
    let json = sandbox.run(&["agent", "list", "--json"], &[]);
    assert!(json.status.success());
    let data: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(
        data["agents"][0]["args"],
        serde_json::json!(["--stdio", "<redacted>"])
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
