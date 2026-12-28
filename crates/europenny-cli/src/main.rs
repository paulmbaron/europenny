//! The `europenny` binary. Subcommands live in one module per crate so that
//! work on the facts side and the bank side does not collide.

mod background;
mod cmd_bank;
mod cmd_facts;
mod cmd_index;
mod cmd_intake;
mod cmd_mcp;
mod cmd_nightly;
mod cmd_session;
#[cfg(test)]
mod plugin_tests;

/// Before a command writes into the data folder: a new one gets its folder
/// names first, as at the start of a chat. Otherwise what the command writes
/// would look like earlier use, and the person's own `Eingang` like the
/// inbox of that time. The first chat still tells the person.
fn set_up(data: &std::path::Path) -> anyhow::Result<()> {
    if data.is_dir() {
        europenny_sessions::ensure_data_dir(data)?;
    }
    Ok(())
}

/// A command: its name, its line from the command's own help (the
/// top-level help) and what runs it.
type Command = (&'static str, &'static str, fn(&[String]) -> i32);

/// The commands. The help, the usage and the dispatch are all read from
/// this one list, so they cannot drift apart.
const COMMANDS: [Command; 12] = [
    (
        "facts",
        "Fact sheets: check, subjects, cards, deadlines, vocabulary",
        cmd_facts::run,
    ),
    (
        "bank",
        "Bank import, recurring series and findings",
        cmd_bank::run,
    ),
    (
        "intake",
        "Document intake: inbox, subject suggestion, draft check, filing, review",
        cmd_intake::run,
    ),
    (
        "index",
        "The index: one entry per knowledge file that is not a fact sheet",
        cmd_index::run,
    ),
    (
        "digest",
        "What needs you, what was filed since you last read it, what waits",
        cmd_intake::run_digest,
    ),
    (
        "session",
        "Chat sessions: register (hooks), read, note what the person decided",
        cmd_session::run,
    ),
    (
        "decisions",
        "What the person decided, per area; proposals waiting for their answer",
        cmd_session::run_decisions,
    ),
    (
        "projects",
        "The person's active projects; parked and done ones with --all",
        cmd_session::run_projects,
    ),
    (
        "project",
        "The card of one project, or `project set` to create or change one",
        cmd_session::run_project,
    ),
    (
        "setup",
        "How far the set-up is, and past chats read with --past-days",
        cmd_session::run_setup,
    ),
    (
        "nightly",
        "Have chats and changed files read without you: when a chat starts (--at-start) or by a scheduler",
        cmd_nightly::run,
    ),
    (
        "mcp",
        "MCP server over fact sheets and the bank store",
        cmd_mcp::run,
    ),
];

/// What the command line asks for: a command to run, or a text the top
/// level answers by itself (the help and the version on stdout with exit
/// 0, the usage on stderr with exit 2 for anything it does not know).
enum TopLevel {
    Run(fn(&[String]) -> i32),
    Answer {
        stdout: bool,
        text: String,
        code: i32,
    },
}

fn top_level(first: Option<&str>) -> TopLevel {
    let answer = |stdout, text, code| TopLevel::Answer { stdout, text, code };
    match first {
        Some("-h" | "--help" | "help") => answer(true, help(), 0),
        Some("-V" | "--version") => answer(true, version(), 0),
        Some(c) => match COMMANDS.iter().find(|(n, _, _)| *n == c) {
            Some((_, _, run)) => TopLevel::Run(*run),
            None => answer(false, usage(), 2),
        },
        None => answer(false, usage(), 2),
    }
}

fn usage() -> String {
    let names: Vec<&str> = COMMANDS.iter().map(|(n, _, _)| *n).collect();
    format!(
        "usage: europenny <{}> ...\n       europenny --help | --version\n",
        names.join("|")
    )
}

fn help() -> String {
    let mut s = format!(
        "europenny {}: the memory of a personal assistant for one person's life\n\nUsage: europenny <command> ...\n\nCommands:\n",
        env!("CARGO_PKG_VERSION")
    );
    for (n, what, _) in COMMANDS {
        s.push_str(&format!("  {n:<10} {what}\n"));
    }
    s.push_str("\nOptions:\n  -h, --help     Print this help\n  -V, --version  Print the version\n\n`europenny <command> --help` describes a command.\n");
    s
}

fn version() -> String {
    format!("europenny {}\n", env!("CARGO_PKG_VERSION"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match top_level(args.first().map(String::as_str)) {
        TopLevel::Run(run) => run(&args[1..]),
        TopLevel::Answer { stdout, text, code } => {
            if stdout {
                print!("{text}");
            } else {
                eprint!("{text}");
            }
            code
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(first: Option<&str>) -> (bool, String, i32) {
        match top_level(first) {
            TopLevel::Answer { stdout, text, code } => (stdout, text, code),
            TopLevel::Run(_) => panic!("{first:?} runs a command"),
        }
    }

    #[test]
    fn help_version_and_usage() {
        let (out, text, code) = answer(Some("--help"));
        assert!(out && code == 0);
        assert!(text.contains("Usage: europenny <command>"), "{text}");
        for (n, _, _) in COMMANDS {
            assert!(text.contains(&format!("  {n} ")), "{n}: {text}");
        }
        assert_eq!(answer(Some("-h")), answer(Some("--help")));
        assert_eq!(answer(Some("help")), answer(Some("--help")));
        let (out, text, code) = answer(Some("--version"));
        assert!(out && code == 0);
        assert_eq!(text, format!("europenny {}\n", env!("CARGO_PKG_VERSION")));
        assert_eq!(answer(Some("-V")), answer(Some("--version")));
        for unknown in [None, Some("nonsense"), Some("--json")] {
            let (out, text, code) = answer(unknown);
            assert!(!out && code == 2, "{unknown:?}");
            assert!(text.starts_with("usage: europenny <facts|bank|"), "{text}");
        }
        assert!(!help().contains(['\u{2013}', '\u{2014}']));
    }

    /// Every listed command is dispatched, each name once; the dispatch
    /// knows no command the list does not hold.
    #[test]
    fn every_listed_command_is_dispatched() {
        let names: std::collections::BTreeSet<&str> = COMMANDS.iter().map(|c| c.0).collect();
        assert_eq!(names.len(), COMMANDS.len());
        for n in names {
            assert!(matches!(top_level(Some(n)), TopLevel::Run(_)), "{n}");
        }
    }
}
