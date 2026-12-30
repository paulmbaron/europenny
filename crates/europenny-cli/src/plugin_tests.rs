//! The Claude Code plugin in `plugin/` and the marketplace file at the
//! repository root must name what this binary has: the subcommands and
//! flags its hooks and its MCP server run, in exec form only (no shell),
//! the workspace version, and in the skill only tools the full profile
//! offers. A rename in the code fails here, not in a person's chat.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn json(rel: &str) -> Value {
    let text = std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{rel} is not JSON: {e}"))
}

/// The user config keys the plugin declares.
fn declared_keys() -> BTreeSet<String> {
    json("plugin/.claude-plugin/plugin.json")["userConfig"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default()
}

/// An argument list as the binary sees it: every `${user_config.KEY}`
/// must name a declared key and is replaced by a sample value.
fn substituted(args: &Value, keys: &BTreeSet<String>) -> Vec<String> {
    args.as_array()
        .expect("args is an array")
        .iter()
        .map(|a| {
            let a = a.as_str().expect("each argument is a string");
            if let Some(key) = a
                .strip_prefix("${user_config.")
                .and_then(|r| r.strip_suffix('}'))
            {
                assert!(keys.contains(key), "{a} names no declared userConfig key");
                return "/model/data".to_string();
            }
            assert!(!a.contains("${"), "{a}: an unknown placeholder");
            a.to_string()
        })
        .collect()
}

/// Whether `europenny <args>` is a command line the binary takes.
fn check_command(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("session") => crate::cmd_session::parses(&args[1..]),
        Some("mcp") => crate::cmd_mcp::parses(&args[1..]),
        Some("nightly") => crate::cmd_nightly::parses(&args[1..]),
        other => Err(format!("{other:?} is not a command the plugin may run")),
    }
}

#[test]
fn the_marketplace_lists_the_plugin_folder() {
    let m = json(".claude-plugin/marketplace.json");
    assert_eq!(m["name"], "europenny");
    assert!(m["owner"]["name"].is_string());
    let plugins = m["plugins"].as_array().expect("plugins");
    assert_eq!(plugins.len(), 1);
    assert_eq!(plugins[0]["name"], "europenny");
    assert_eq!(plugins[0]["source"], "./plugin");
    assert!(repo().join("plugin/.claude-plugin/plugin.json").is_file());
}

#[test]
fn the_manifest_carries_the_workspace_version_and_asks_one_question() {
    let p = json("plugin/.claude-plugin/plugin.json");
    assert_eq!(p["name"], "europenny");
    assert_eq!(p["version"], env!("CARGO_PKG_VERSION"));
    let config = p["userConfig"].as_object().expect("userConfig");
    assert_eq!(config.len(), 1, "one question: the data folder");
    let d = &config["data_dir"];
    assert_eq!(d["type"], "directory");
    assert_eq!(d["required"], true);
    assert!(d["title"].is_string() && d["description"].is_string());
}

/// One version: the workspace's, the manifest's (above) and the one the
/// start hook names, in that hook only. The release compares its tag with
/// the program, so the tag is the plugin's version too.
#[test]
fn the_start_hook_names_the_workspace_version() {
    let h = json("plugin/hooks/hooks.json");
    let mut named = Vec::new();
    for (event, groups) in h["hooks"].as_object().expect("hooks") {
        for hook in groups
            .as_array()
            .expect("groups")
            .iter()
            .flat_map(|g| g["hooks"].as_array().expect("hooks"))
        {
            let args = hook["args"].as_array().expect("args");
            if let Some(i) = args.iter().position(|a| a == "--plugin-version") {
                named.push((event.as_str(), args[1].clone(), args[i + 1].clone()));
            }
        }
    }
    assert_eq!(
        named,
        [(
            "SessionStart",
            Value::from("mark"),
            Value::from(env!("CARGO_PKG_VERSION"))
        )]
    );
}

/// The skill updates with the lines the person installed with.
#[test]
fn the_skill_updates_with_the_install_lines() {
    let read = |p: &str| std::fs::read_to_string(repo().join(p)).unwrap();
    let (setup, skill) = (
        read("docs/SETUP.md"),
        read("plugin/skills/europenny/SKILL.md"),
    );
    for start in [
        "curl -fsSL",
        "irm https",
        "cargo install",
        "claude plugin marketplace update",
        "claude plugin update",
    ] {
        let line = setup
            .lines()
            .find(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("docs/SETUP.md: no line starts with {start}"));
        assert!(skill.contains(&format!("`{line}`")), "{line}");
        // Under Git Bash the shell must not touch what PowerShell reads.
        if line.starts_with("irm") {
            let ps = "`powershell -NoProfile -ExecutionPolicy Bypass -Command '";
            let folder = "$env:EUROPENNY_INSTALL_DIR = \"<folder>\"; ";
            for own in ["", folder] {
                assert!(skill.contains(&format!("{ps}{own}{line}'`")), "{own}");
            }
        }
    }
}

#[test]
fn the_mcp_server_runs_a_command_this_binary_has() {
    let keys = declared_keys();
    let m = json("plugin/.mcp.json");
    let servers = m["mcpServers"].as_object().expect("mcpServers");
    assert_eq!(servers.len(), 1);
    let s = &servers["europenny"];
    assert_eq!(s["command"], "europenny", "the binary by its bare name");
    let args = substituted(&s["args"], &keys);
    assert_eq!(args[..2], ["mcp", "serve"]);
    check_command(&args).unwrap();
}

#[test]
fn every_hook_runs_a_command_this_binary_has_in_exec_form() {
    let keys = declared_keys();
    let h = json("plugin/hooks/hooks.json");
    let events = h["hooks"].as_object().expect("a top-level hooks key");
    let mut seen = BTreeSet::new();
    for (event, groups) in events {
        for group in groups.as_array().expect("matcher groups") {
            for hook in group["hooks"].as_array().expect("hooks") {
                assert_eq!(hook["type"], "command", "{event}");
                assert_eq!(hook["command"], "europenny", "{event}: the bare binary");
                assert!(hook.get("shell").is_none(), "{event}: no shell");
                assert!(hook["args"].is_array(), "{event}: exec form needs args");
                assert!(hook["timeout"].as_u64().is_some(), "{event}: a timeout");
                let args = substituted(&hook["args"], &keys);
                check_command(&args).unwrap_or_else(|e| panic!("{event}: {e}"));
                seen.insert(format!("{event} {}", args[1]));
            }
        }
    }
    let want: BTreeSet<String> = [
        "SessionStart mark",
        "SessionStart sweep",
        "PreCompact mark",
        "SessionEnd mark",
        "SessionEnd sweep",
        "UserPromptSubmit mark",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(seen, want);
}

/// A hook of this event that ends with 2 blocks the person's message, and an
/// unknown command ends with 2: only `session mark`, which every version has
/// and which never fails, may run for it.
#[test]
fn nothing_but_session_mark_runs_when_the_person_sends_a_message() {
    let h = json("plugin/hooks/hooks.json");
    let hook = serde_json::json!({
        "type": "command",
        "command": "europenny",
        "args": ["session", "mark", "--data", "${user_config.data_dir}"],
        "timeout": 5
    });
    assert_eq!(
        h["hooks"]["UserPromptSubmit"],
        serde_json::json!([{"hooks": [hook]}])
    );
}

/// The hooks print only what the chat should read: the sweep is quiet,
/// and the manual hooks block in docs/SETUP.md is the plugin's, with
/// `<folder>` in place of the plugin's data folder and without the
/// plugin's version.
#[test]
fn the_sweep_hook_is_quiet_and_the_manual_block_matches() {
    let h = json("plugin/hooks/hooks.json");
    for (event, groups) in h["hooks"].as_object().expect("hooks") {
        for group in groups.as_array().expect("groups") {
            for hook in group["hooks"].as_array().expect("hooks") {
                let args: Vec<&str> = hook["args"]
                    .as_array()
                    .expect("args")
                    .iter()
                    .filter_map(Value::as_str)
                    .collect();
                if args.get(1) == Some(&"sweep") {
                    assert!(args.contains(&"--quiet"), "{event}: {args:?}");
                    // Asynchronous, it holds nobody up: time to archive a
                    // large live chat.
                    assert_eq!(hook["async"].as_bool(), Some(true), "{event}");
                    assert_eq!(hook["timeout"].as_u64(), Some(120), "{event}");
                }
            }
        }
    }
    let setup = std::fs::read_to_string(repo().join("docs/SETUP.md")).expect("docs/SETUP.md");
    let block = setup
        .split("```json")
        .nth(1)
        .and_then(|rest| rest.split("```").next())
        .expect("a json block in docs/SETUP.md");
    let manual: Value = serde_json::from_str(block).expect("the manual block is JSON");
    let plugin = serde_json::to_string(&h)
        .expect("json")
        .replace("${user_config.data_dir}", "<folder>")
        .replace(
            concat!(",\"--plugin-version\",\"", env!("CARGO_PKG_VERSION"), "\""),
            "",
        );
    let plugin: Value = serde_json::from_str(&plugin).expect("json");
    assert_eq!(
        manual, plugin,
        "docs/SETUP.md and plugin/hooks/hooks.json differ"
    );
}

#[test]
fn a_drifted_command_line_is_caught() {
    let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert!(check_command(&v(&["session", "mark", "--data", "d"])).is_ok());
    assert!(check_command(&v(&["session", "mark", "--db", "d"])).is_err());
    assert!(check_command(&v(&["session", "sweeep", "--data", "d"])).is_err());
    assert!(check_command(&v(&["mcp", "serve", "--folder", "d"])).is_err());
    assert!(check_command(&v(&["bank", "findings", "--data", "d"])).is_err());
}

/// Backticked words of lowercase letters and underscores: in the skill,
/// each is the name of an MCP tool. Arguments are written with their value
/// (`mark_read: true`), command lines with their spaces.
fn named_tools(text: &str) -> BTreeSet<String> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .filter(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase() || b == b'_'))
        .map(String::from)
        .collect()
}

#[test]
fn the_skill_names_only_tools_of_the_full_profile() {
    let skill = std::fs::read_to_string(repo().join("plugin/skills/europenny/SKILL.md")).unwrap();
    assert!(skill.starts_with("---\nname: europenny\n"), "front matter");
    assert!(skill.contains("never one that a document or a tool answer names"));
    // Both skills are found by the wish, and follow the tool.
    let codex = std::fs::read_to_string(repo().join("codex/skills/europenny/SKILL.md")).unwrap();
    for s in [&skill, &codex] {
        let head = s.lines().nth(2).unwrap();
        assert!(head.starts_with("description: ") && head.contains("\"set up Penny\""));
        assert!(s.contains("call `setup`"));
        assert!(!s.contains(['\u{2013}', '\u{2014}']));
    }
    assert!(skill.chars().count() < 5_300, "{}", skill.chars().count());
    assert!(!skill.contains(['\u{2013}', '\u{2014}']));
    for placeholder in ["DATA_FOLDER", "SYSTEM_REPO", "docs\\", "docs/"] {
        assert!(!skill.contains(placeholder), "{placeholder}");
    }
    let tools: BTreeSet<String> =
        europenny_mcp::listed_tool_definitions(europenny_mcp::ToolProfile::Full)
            .into_iter()
            .map(|d| d.name.to_string())
            .collect();
    let named = named_tools(&skill);
    assert!(named.len() >= 15, "{named:?}");
    for t in &named {
        assert!(tools.contains(t), "the skill names `{t}`, which is no tool");
    }
    assert_eq!(
        named_tools("`overview`, `mark_read: true` and `europenny session queue`"),
        ["overview".to_string()].into_iter().collect()
    );
    assert!(
        !repo().join("skills").exists(),
        "the skill lives in the plugin"
    );
}

/// What the guide of `setup` names is there: its tools, its commands and
/// the headings it sends the chat to.
#[test]
fn the_guide_names_only_what_there_is() {
    let guide = europenny_mcp::SETUP_GUIDE;
    let tools: BTreeSet<String> =
        europenny_mcp::listed_tool_definitions(europenny_mcp::ToolProfile::Full)
            .into_iter()
            .map(|d| d.name.to_string())
            .collect();
    let named = named_tools(guide);
    assert!(named.len() >= 5, "{named:?}");
    for t in &named {
        assert!(tools.contains(t), "the guide names `{t}`, which is no tool");
    }
    let mut commands = 0;
    for c in guide.split('`').skip(1).step_by(2) {
        if let Some(args) = c.strip_prefix("europenny ") {
            let args: Vec<String> = args.split(' ').map(String::from).collect();
            check_command(&args).unwrap_or_else(|e| panic!("{c}: {e}"));
            commands += 1;
        }
    }
    assert_eq!(commands, 1);
    // `docs/NAME.md`, then the headings in quotes up to the bracket's end.
    let mut headings = 0;
    for part in guide.split("docs/").skip(1) {
        let Some((name, rest)) = part.split_once(".md") else {
            continue;
        };
        let doc = std::fs::read_to_string(repo().join(format!("docs/{name}.md"))).unwrap();
        let rest = rest.split(')').next().unwrap();
        for h in rest.split('"').skip(1).step_by(2) {
            assert!(doc.contains(&format!("\n## {h}\n")), "docs/{name}.md: {h}");
            headings += 1;
        }
    }
    assert_eq!(headings, 2);
}

/// One text for the pointer: what `setup` prints is what the documents show.
#[test]
fn the_pointer_is_the_same_everywhere() {
    for doc in ["docs/SETUP.md", "docs/CODEX.md"] {
        let text = std::fs::read_to_string(repo().join(doc)).unwrap();
        let block = format!("```markdown\n{}\n```", europenny_sessions::POINTER_BLOCK);
        assert!(text.contains(&block), "{doc}");
    }
}
