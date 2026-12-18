//! `moneypenny mcp serve`: the MCP server over stdio.
//!
//! stdout belongs to the protocol. Usage errors and server errors go to
//! stderr; `--help` is the only thing printed to stdout, and only before a
//! session starts.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use moneypenny_mcp::{DEFAULT_RUN_LIMIT, Settings, ToolProfile, serve_stdio};

#[derive(Parser, Debug)]
#[command(
    name = "moneypenny mcp",
    about = "MCP server over fact sheets and the bank store"
)]
struct McpArgs {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Serve MCP over stdin and stdout until the client disconnects.
    Serve {
        /// The data folder.
        #[arg(long)]
        data: PathBuf,
        /// The bank store; default <data>/_moneypenny/moneypenny.db. A missing store is fine.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Name of the folder inside each vault that holds the sheets.
        #[arg(long, default_value = "akten")]
        sheets_dir: String,
        /// Name accepted as the `user` level (repeatable).
        #[arg(long = "user-alias", value_name = "NAME")]
        user_alias: Vec<String>,
        /// Name of the inbox folder inside the data folder.
        #[arg(long, default_value = "eingang")]
        inbox: String,
        /// Which tools the server offers: full (default, every tool),
        /// read-only (only the reading tools; the digest without mark_read)
        /// or unattended (reading, sheet_check, sheet_write up to the run
        /// limit, inbox_pull, inbox_note and the digest without mark_read;
        /// never sheet_review, ack_finding or intake_recover).
        #[arg(long, value_name = "PROFILE", value_parser = parse_profile)]
        profile: Option<ToolProfile>,
        /// The same as --profile read-only.
        #[arg(long, conflicts_with = "profile")]
        read_only: bool,
        /// Most sheets sheet_write files in one server run under the
        /// unattended profile; then it refuses with "run limit reached".
        #[arg(long, value_name = "N", default_value_t = DEFAULT_RUN_LIMIT)]
        run_limit: usize,
        /// Largest original sheet_write files, in MB.
        #[arg(long, value_name = "MB", default_value_t = moneypenny_intake::DEFAULT_MAX_ORIGINAL_MB)]
        max_original_mb: u64,
    },
}

fn parse_profile(s: &str) -> Result<ToolProfile, String> {
    ToolProfile::parse(s)
        .ok_or_else(|| format!("unknown profile `{s}`; profiles: full, read-only, unattended"))
}

fn settings(cmd: Command) -> Settings {
    let Command::Serve {
        data,
        db,
        sheets_dir,
        user_alias,
        inbox,
        profile,
        read_only,
        run_limit,
        max_original_mb,
    } = cmd;
    let mut s = Settings::new(data);
    if let Some(db) = db {
        s.db_path = db;
    }
    s.sheets_dir = sheets_dir;
    s.user_aliases = user_alias;
    s.inbox_dir = inbox;
    s.profile = match (profile, read_only) {
        (Some(p), _) => p,
        (None, true) => ToolProfile::ReadOnly,
        (None, false) => ToolProfile::Full,
    };
    s.run_limit = run_limit;
    s.max_original_mb = max_original_mb;
    s
}

/// Entry point for `moneypenny mcp`; `args` are the arguments after `mcp`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("moneypenny mcp".to_string()).chain(args.iter().cloned());
    let parsed = match McpArgs::try_parse_from(argv) {
        Ok(p) => p,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    let settings = settings(parsed.command);
    if !settings.data_dir.is_dir() {
        // The session still starts; every tool reports the folder.
        eprintln!(
            "moneypenny mcp: data folder not found: {}; serving anyway, every tool will report it",
            settings.data_dir.display()
        );
    }
    match serve_stdio(settings) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("moneypenny mcp: {e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn settings_from_arguments() {
        let parsed = McpArgs::try_parse_from([
            "moneypenny mcp",
            "serve",
            "--data",
            "d",
            "--sheets-dir",
            "papiere",
            "--user-alias",
            "Anna",
            "--user-alias",
            "Ben",
        ])
        .unwrap();
        let s = settings(parsed.command);
        assert_eq!(s.data_dir, PathBuf::from("d"));
        assert_eq!(
            s.db_path,
            PathBuf::from("d").join("_moneypenny").join("moneypenny.db")
        );
        assert_eq!(s.sheets_dir, "papiere");
        assert_eq!(s.user_aliases, ["Anna", "Ben"]);
        assert_eq!(s.inbox_dir, "eingang");
        assert_eq!(s.profile, ToolProfile::Full);
        assert_eq!(
            s.max_original_mb,
            moneypenny_intake::DEFAULT_MAX_ORIGINAL_MB
        );
        let parsed =
            McpArgs::try_parse_from(["moneypenny mcp", "serve", "--data", "d", "--db", "x.db"])
                .unwrap();
        assert_eq!(settings(parsed.command).db_path, PathBuf::from("x.db"));
        let parsed = McpArgs::try_parse_from([
            "moneypenny mcp",
            "serve",
            "--data",
            "d",
            "--read-only",
            "--inbox",
            "inbox",
            "--max-original-mb",
            "600",
        ])
        .unwrap();
        let s = settings(parsed.command);
        assert_eq!(s.profile, ToolProfile::ReadOnly);
        assert_eq!(s.inbox_dir, "inbox");
        assert_eq!(s.max_original_mb, 600);
    }

    #[test]
    fn profiles_and_the_run_limit() {
        let serve = |extra: &[&str]| {
            let mut v = vec!["moneypenny mcp", "serve", "--data", "d"];
            v.extend_from_slice(extra);
            McpArgs::try_parse_from(v).map(|p| settings(p.command))
        };
        for (flag, want) in [
            ("full", ToolProfile::Full),
            ("read-only", ToolProfile::ReadOnly),
            ("unattended", ToolProfile::Unattended),
        ] {
            assert_eq!(serve(&["--profile", flag]).unwrap().profile, want);
        }
        let s = serve(&["--profile", "unattended", "--run-limit", "5"]).unwrap();
        assert_eq!(s.run_limit, 5);
        assert_eq!(serve(&[]).unwrap().run_limit, DEFAULT_RUN_LIMIT);
        let e = serve(&["--profile", "everything"]).unwrap_err().to_string();
        assert!(e.contains("profiles: full, read-only, unattended"), "{e}");
        // The old flag and a profile together are a usage error.
        assert!(serve(&["--read-only", "--profile", "full"]).is_err());
    }

    #[test]
    fn bad_usage_exits_2() {
        // A missing data folder no longer stops the server; the stdio
        // integration test covers that case in a real session.
        assert_eq!(run(&args(&["serve"])), 2);
        assert_eq!(run(&args(&["nonsense"])), 2);
        assert_eq!(run(&args(&["--help"])), 0);
    }
}
