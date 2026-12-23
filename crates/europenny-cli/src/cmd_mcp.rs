//! `europenny mcp serve`: the MCP server over stdio.
//!
//! stdout belongs to the protocol. Usage errors and server errors go to
//! stderr; `--help` is the only thing printed to stdout, and only before a
//! session starts.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use europenny_mcp::{DEFAULT_RUN_LIMIT, Settings, ToolProfile, serve_stdio};
use europenny_sessions::ClientHomes;

#[derive(Parser, Debug)]
#[command(
    name = "europenny mcp",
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
        /// Another bank store instead of <data>/_europenny/europenny.db (a
        /// missing store is fine); left out of the help.
        #[arg(long, value_name = "STORE", hide = true)]
        db: Option<PathBuf>,
        /// Name of the folder inside each vault that holds the sheets.
        /// (default: [folders] of the data folder's europenny.toml)
        #[arg(long)]
        sheets_dir: Option<String>,
        /// Name accepted as the `user` level (repeatable).
        #[arg(long = "user-alias", value_name = "NAME")]
        user_alias: Vec<String>,
        /// Name of the inbox folder inside the data folder.
        /// (default: [folders] of the data folder's europenny.toml)
        #[arg(long)]
        inbox: Option<String>,
        /// Which tools the server offers: full (default, every tool),
        /// read-only (only the tools that read; the digest without
        /// mark_read; nothing is written, the data folder is not made) or
        /// unattended (what a run without the person needs: reading,
        /// checking, filing sheets up to the run limit, pulling, importing
        /// with an installed profile, noting; never an answer only the
        /// person gives: no review, no acknowledgement, no recovery, no
        /// confirmed decision, no profile written, no digest marked read).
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
        #[arg(long, value_name = "MB", default_value_t = europenny_intake::DEFAULT_MAX_ORIGINAL_MB)]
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
    let mut s = Settings::new(data).with_folders(inbox.as_deref(), sheets_dir.as_deref());
    if let Some(db) = db {
        s.db_path = db;
    }
    s.user_aliases = user_alias;
    s.profile = match (profile, read_only) {
        (Some(p), _) => p,
        (None, true) => ToolProfile::ReadOnly,
        (None, false) => ToolProfile::Full,
    };
    s.run_limit = run_limit;
    s.max_original_mb = max_original_mb;
    s
}

/// Whether `europenny mcp <args>` is a command line this binary takes,
/// checked without starting the server. For the plugin's `.mcp.json`.
#[cfg(test)]
pub(crate) fn parses(args: &[String]) -> Result<(), String> {
    let argv = std::iter::once("europenny mcp".to_string()).chain(args.iter().cloned());
    McpArgs::try_parse_from(argv)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A new data folder is set up on first use (the folder itself when its
/// parent exists, and its _europenny folder), only by the full profile:
/// the read-only profile writes nothing and the unattended one makes no
/// folder, so both answer that a missing folder does not exist. `None`
/// when this profile does not set up; else whether the folder was made.
fn set_up(s: &Settings) -> Option<Result<bool, europenny_sessions::SessionError>> {
    (s.profile == ToolProfile::Full).then(|| europenny_sessions::ensure_data_dir(&s.data_dir))
}

/// Whether the server sweeps when a client connects: only for a client without hooks
/// (one of `homes` holds transcripts), so that a person who never opens
/// Claude Code has their chats read too; only in the full profile and not
/// in a reading run.
fn sweeps_at_start(s: &Settings, homes: &ClientHomes) -> bool {
    writes_beside(s) && !homes.present().is_empty()
}

/// A sweep less than this many minutes ago is enough.
const SWEEP_AGAIN_MINUTES: i64 = 10;

/// True when the sweep that stored the start brief at `built` ran less
/// than [`SWEEP_AGAIN_MINUTES`] before `now`. A pure decision.
fn just_swept(built: &str, now: &str) -> bool {
    let t = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
    matches!((t(built), t(now)), (Some(b), Some(n))
        if n >= b && n - b < chrono::Duration::minutes(SWEEP_AGAIN_MINUTES))
}

/// How long a sweep that met another write waits before its one retry.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The pause between two looks for words typed in a client without hooks.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// The pause after a look, and the taking in it led to, that took `took`: at
/// most a twentieth of the time goes into them, however slow the disk.
fn pause(took: std::time::Duration) -> std::time::Duration {
    LOOK_EVERY.max(took * 20)
}

/// While the server runs: when something was typed in a client without
/// hooks since the archive last took its chat in, it is taken in, so that every server finds it. Nothing is written or locked otherwise.
/// The brief is left to the sweeps of the chats' starts and ends.
fn watch(s: &Settings, homes: &ClientHomes) -> ! {
    let mut w = europenny_sessions::Watch::default();
    loop {
        let start = std::time::Instant::now();
        if w.typed(&s.data_dir).unwrap_or(false) {
            let now = europenny_sessions::now_text();
            // What did not go through is due again at the next look.
            let _ = w.take(&s.data_dir, homes, &now);
        }
        std::thread::sleep(pause(start.elapsed()));
    }
}

/// Whether the server writes beside its answers: only in the full profile
/// and not in a reading run.
fn writes_beside(s: &Settings) -> bool {
    s.profile == ToolProfile::Full
        && s.set_up_problem.is_none()
        && !europenny_sessions::in_reading_run()
}

/// Once a client is connected, on a thread of its own: one quiet sweep, as
/// the hooks run it, for a client without hooks, then [`watch`]. The server
/// answers meanwhile, and ends without waiting (a sweep cut off goes on at
/// the next one). No sweep when one ran minutes ago; one retry when another
/// write runs.
fn sweep_beside(s: &Settings, hooks: bool) {
    if !writes_beside(s) {
        return;
    }
    let s = s.clone();
    let _ = std::thread::Builder::new()
        .name("sweep".into())
        .spawn(move || {
            let homes = crate::cmd_session::client_homes();
            let brief = europenny_mcp::read_stored_brief(&s.data_dir);
            let now = europenny_sessions::now_text();
            let sweep = || {
                let now = europenny_sessions::now_text();
                europenny_sessions::sweep_with(&s.data_dir, &now, false, &homes, &mut || {
                    let _ = crate::cmd_session::refresh_brief(&s, &now);
                })
            };
            let due = !hooks
                && sweeps_at_start(&s, &homes)
                && !brief.is_some_and(|b| just_swept(&b.built, &now));
            if due && sweep().is_err_and(|e| e.is_busy()) {
                std::thread::sleep(BUSY_WAIT);
                let _ = sweep();
            }
            watch(&s, &homes)
        });
}

/// Entry point for `europenny mcp`; `args` are the arguments after `mcp`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny mcp".to_string()).chain(args.iter().cloned());
    let parsed = match McpArgs::try_parse_from(argv) {
        Ok(p) => p,
        Err(e) => {
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return code;
        }
    };
    let Command::Serve {
        inbox, sheets_dir, ..
    } = &parsed.command;
    let (inbox, sheets_dir) = (inbox.clone(), sheets_dir.clone());
    // A new folder gets its folder names when it is set up, so they are
    // read again after it.
    let mut settings = settings(parsed.command);
    if let Some(r) = set_up(&settings) {
        match r {
            Ok(made) => {
                settings = settings.with_folders(inbox.as_deref(), sheets_dir.as_deref());
                settings.created_now = made;
            }
            Err(e) => {
                eprintln!(
                    "europenny mcp: the data folder {} is not ready: {e}; serving anyway, every tool will report it",
                    settings.data_dir.display()
                );
                settings.set_up_problem = Some(e.to_string());
            }
        }
    }
    match serve_stdio(settings, sweep_beside) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("europenny mcp: {e}");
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
    fn a_sweep_of_minutes_ago_is_enough() {
        let built = "2026-12-20T12:00:00.000Z";
        assert!(just_swept(built, "2026-12-20T12:05:00.000Z"));
        assert!(!just_swept(built, "2026-12-20T12:11:00.000Z"));
        assert!(!just_swept(built, "2026-12-20T11:00:00.000Z"));
        assert!(!just_swept("", built));
    }

    #[test]
    fn a_slow_look_is_made_less_often() {
        let ms = std::time::Duration::from_millis;
        assert_eq!(pause(ms(5)), LOOK_EVERY);
        assert_eq!(pause(ms(2_000)), ms(40_000));
    }

    #[test]
    fn settings_from_arguments() {
        let parsed = McpArgs::try_parse_from([
            "europenny mcp",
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
            PathBuf::from("d").join("_europenny").join("europenny.db")
        );
        assert_eq!(s.sheets_dir, "papiere");
        assert_eq!(s.user_aliases, ["Anna", "Ben"]);
        assert_eq!(s.inbox_dir, "inbox");
        assert_eq!(s.profile, ToolProfile::Full);
        assert_eq!(s.max_original_mb, europenny_intake::DEFAULT_MAX_ORIGINAL_MB);
        let parsed =
            McpArgs::try_parse_from(["europenny mcp", "serve", "--data", "d", "--db", "x.db"])
                .unwrap();
        assert_eq!(settings(parsed.command).db_path, PathBuf::from("x.db"));
        let parsed = McpArgs::try_parse_from([
            "europenny mcp",
            "serve",
            "--data",
            "d",
            "--read-only",
            "--inbox",
            "post",
            "--max-original-mb",
            "600",
        ])
        .unwrap();
        let s = settings(parsed.command);
        assert_eq!(s.profile, ToolProfile::ReadOnly);
        assert_eq!(s.inbox_dir, "post");
        assert_eq!(s.max_original_mb, 600);
    }

    #[test]
    fn profiles_and_the_run_limit() {
        let serve = |extra: &[&str]| {
            let mut v = vec!["europenny mcp", "serve", "--data", "d"];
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
    fn command_lines_are_checked_without_serving() {
        assert!(parses(&args(&["serve", "--data", "d"])).is_ok());
        assert!(parses(&args(&["serve", "--data", "d", "--profile", "unattended"])).is_ok());
        assert!(parses(&args(&["serve"])).is_err());
        assert!(parses(&args(&["serve", "--data", "d", "--nope"])).is_err());
    }

    #[test]
    fn only_the_full_profile_makes_the_data_folder() {
        let tmp = tempfile::tempdir().unwrap();
        for p in [ToolProfile::ReadOnly, ToolProfile::Unattended] {
            let mut s = Settings::new(tmp.path().join("ro"));
            s.profile = p;
            assert!(set_up(&s).is_none());
            assert!(!tmp.path().join("ro").exists());
        }
        let s = Settings::new(tmp.path().join("full"));
        assert!(set_up(&s).unwrap().unwrap());
        assert!(tmp.path().join("full/_europenny").is_dir());
        assert!(!set_up(&s).unwrap().unwrap());
    }

    #[test]
    fn a_sweep_at_the_start_needs_a_client_without_hooks_and_the_full_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let homes = ClientHomes::none().with(europenny_sessions::Client::Codex, tmp.path());
        let mut s = Settings::new(tmp.path().join("d"));
        assert!(!sweeps_at_start(&s, &homes));
        std::fs::create_dir(tmp.path().join("sessions")).unwrap();
        assert!(sweeps_at_start(&s, &homes));
        assert!(!sweeps_at_start(&s, &ClientHomes::none()));
        for p in [ToolProfile::ReadOnly, ToolProfile::Unattended] {
            s.profile = p;
            assert!(!sweeps_at_start(&s, &homes));
        }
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
