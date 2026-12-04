//! `kontor mcp serve`: the MCP server over stdio.
//!
//! stdout belongs to the protocol. Usage errors and server errors go to
//! stderr; `--help` is the only thing printed to stdout, and only before a
//! session starts.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use kontor_mcp::{Settings, serve_stdio};

#[derive(Parser, Debug)]
#[command(
    name = "kontor mcp",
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
        /// The bank store; default <data>/_kontor/kontor.db. A missing store is fine.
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
        /// Hide and refuse the tools that change files or the store
        /// (sheet_write, sheet_review, ack_finding, intake_recover).
        #[arg(long)]
        read_only: bool,
        /// Largest original sheet_write files, in MB.
        #[arg(long, value_name = "MB", default_value_t = kontor_intake::DEFAULT_MAX_ORIGINAL_MB)]
        max_original_mb: u64,
    },
}

fn settings(cmd: Command) -> Settings {
    let Command::Serve {
        data,
        db,
        sheets_dir,
        user_alias,
        inbox,
        read_only,
        max_original_mb,
    } = cmd;
    let mut s = Settings::new(data);
    if let Some(db) = db {
        s.db_path = db;
    }
    s.sheets_dir = sheets_dir;
    s.user_aliases = user_alias;
    s.inbox_dir = inbox;
    s.read_only = read_only;
    s.max_original_mb = max_original_mb;
    s
}

/// Entry point for `kontor mcp`; `args` are the arguments after `mcp`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("kontor mcp".to_string()).chain(args.iter().cloned());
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
            "kontor mcp: data folder not found: {}; serving anyway, every tool will report it",
            settings.data_dir.display()
        );
    }
    match serve_stdio(settings) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("kontor mcp: {e}");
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
            "kontor mcp",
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
            PathBuf::from("d").join("_kontor").join("kontor.db")
        );
        assert_eq!(s.sheets_dir, "papiere");
        assert_eq!(s.user_aliases, ["Anna", "Ben"]);
        assert_eq!(s.inbox_dir, "eingang");
        assert!(!s.read_only);
        assert_eq!(s.max_original_mb, kontor_intake::DEFAULT_MAX_ORIGINAL_MB);
        let parsed =
            McpArgs::try_parse_from(["kontor mcp", "serve", "--data", "d", "--db", "x.db"])
                .unwrap();
        assert_eq!(settings(parsed.command).db_path, PathBuf::from("x.db"));
        let parsed = McpArgs::try_parse_from([
            "kontor mcp",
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
        assert!(s.read_only);
        assert_eq!(s.inbox_dir, "inbox");
        assert_eq!(s.max_original_mb, 600);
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
