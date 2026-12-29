//! `europenny session ...` and `europenny decisions ...`: register chat
//! sessions (hooks), read one, note what it held, list and answer the
//! decisions. See docs/SESSIONS.md.
//!
//! `mark` and `sweep` call `europenny_sessions` directly. When
//! `EUROPENNY_SESSION_RUN` is set, `mark` registers the session as the
//! reading run's own (never queued) and `sweep` does nothing. `mark` never fails a hook: whatever goes wrong, it writes one
//! line to stderr and exits 0. For a message the person sends it registers
//! nothing and only names the documents handed over in it ([`at_prompt`]).
//! The other commands run the MCP tools' handlers, so the CLI and the server
//! give the same text and JSON.

use std::io::{IsTerminal as _, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use europenny_mcp::{BankCache, Ctx, ServerRun, Settings, ToolProfile, call_tool};
use europenny_sessions::{
    MAX_HOOK_INPUT, Outside, RUN_ENV, forget, in_reading_run, mark_start_with, now_text,
    old_context, start_refusal, sweep_with, tell_update,
};
use serde_json::{Map, Value, json};

#[derive(Parser)]
#[command(
    name = "europenny session",
    about = "Chat sessions: register (hooks), read, note what the person decided"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct Common {
    /// The data folder
    #[arg(long)]
    data: PathBuf,
    /// Name of the inbox folder inside the data folder
    /// (default: [folders] of the data folder's europenny.toml)
    #[arg(long)]
    inbox: Option<String>,
    /// Name of the folder inside each vault that holds the sheets
    /// (default: [folders] of the data folder's europenny.toml)
    #[arg(long)]
    sheets_dir: Option<String>,
    /// Name accepted as the `user` level (repeatable)
    #[arg(long = "user-alias", value_name = "NAME")]
    user_alias: Vec<String>,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Fold the hooks' registrations into the queue and register transcripts
    /// in the transcript roots (configured, or learned from the hooks and
    /// then only from the time each was learned) that the queue misses or
    /// that grew; then store the start brief's facts for the next chats in
    /// _europenny/sessions/brief.json; then archive the person's typed
    /// messages into _europenny/sessions/raw/ (at most 32 MiB of
    /// transcripts per sweep, oldest first; --report says how many wait). Prints
    /// nothing unless --report. Does nothing when EUROPENNY_SESSION_RUN is
    /// set.
    Sweep {
        #[command(flatten)]
        common: Common,
        /// Print what the sweep did
        #[arg(long)]
        report: bool,
        /// Report what the sweep would fold, register and move; change nothing
        #[arg(long)]
        dry_run: bool,
        /// Print nothing at all, not even an error, and exit 0: for the hook
        /// (what went wrong shows in the overview and session_queue)
        #[arg(long, conflicts_with_all = ["report", "dry_run", "json"])]
        quiet: bool,
    },
    /// How to note a session: procedure, fields, quote rules, areas.
    Guide {
        #[command(flatten)]
        common: Common,
    },
    /// Files, folders and repositories the chats worked on, newest first:
    /// when, in which chat, what was asked there, whether it still exists.
    Recent {
        #[command(flatten)]
        common: Common,
        /// Every word must be in the path or in what was asked
        words: Vec<String>,
        /// Only the last so many days
        #[arg(long)]
        days: Option<i64>,
        /// Most places listed
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Sessions not yet read, newest first.
    Queue {
        #[command(flatten)]
        common: Common,
        /// Most sessions listed
        #[arg(long)]
        limit: Option<usize>,
    },
    /// The compact text of one queued session, newest first, in pages.
    Digest {
        #[command(flatten)]
        common: Common,
        /// The session id
        session: String,
        /// Page 1 is the newest
        #[arg(long)]
        page: Option<usize>,
        /// One typed message in full
        #[arg(long)]
        position: Option<usize>,
        /// With --position: characters to skip
        #[arg(long)]
        offset: Option<usize>,
    },
    /// Check and store a session's note from a TOML draft (a file, or - for stdin).
    Note {
        #[command(flatten)]
        common: Common,
        /// The draft file, or - for stdin
        draft: String,
    },
    /// Delete the tool's archive of one session (what the person typed
    /// there), of a Codex chat that of its whole thread, and never archive
    /// it again; records already noted stay.
    /// Refused when EUROPENNY_SESSION_RUN is set.
    Forget {
        #[command(flatten)]
        common: Common,
        /// The session id
        session: String,
        /// Report what would be removed; change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Decisions an older version stored with what the assistant wrote
    /// before europenny began reading this client's chats: their ids, never
    /// that text, which no view shows. Changes nothing without --remove.
    /// Refused when EUROPENNY_SESSION_RUN is set.
    Context {
        #[command(flatten)]
        common: Common,
        /// Delete that text from the records; the quotes stay, there is no undo
        #[arg(long)]
        remove: bool,
    },
}

#[derive(Parser)]
#[command(
    name = "europenny decisions",
    about = "What the person decided, per area; proposals waiting for their answer"
)]
struct DecisionsCli {
    #[command(flatten)]
    common: Common,
    /// Only this area
    #[arg(long)]
    area: Option<String>,
    /// Also superseded and rejected records
    #[arg(long)]
    all: bool,
    /// Without --area: every record of every area, not one line per area
    #[arg(long, conflicts_with = "area")]
    all_areas: bool,
}

#[derive(Parser)]
#[command(
    name = "europenny decisions confirm",
    about = "The person's yes or no to a record; only on their explicit word"
)]
struct ConfirmCli {
    #[command(flatten)]
    common: Common,
    /// The proposal's id, or a unique start of at least 4 characters
    id: String,
    /// The person said yes
    #[arg(long, conflicts_with = "no", required_unless_present = "no")]
    yes: bool,
    /// The person said no
    #[arg(long)]
    no: bool,
}

fn settings(c: &Common) -> Settings {
    let mut s = Settings::new(&c.data).with_folders(c.inbox.as_deref(), c.sheets_dir.as_deref());
    // The reading run's variable marks an unattended run: its notes are
    // stored as such, under the unattended rules, and it cannot answer for
    // the person. A person's own shell does not set it.
    if in_reading_run() {
        s.profile = ToolProfile::Unattended;
    }
    s.user_aliases = c.user_alias.clone();
    s.outside = outside();
    s
}

/// Run a tool handler with `--json` as its format and print its answer.
fn via_tool(c: &Common, name: &str, mut args: Map<String, Value>) -> Result<i32> {
    // A reading run sets nothing up; the tool refuses a new folder.
    let writes = [
        "session_note",
        "session_digest",
        "decision_confirm",
        "project_set",
    ];
    let past = name == "setup" && args.contains_key("past_days");
    if (writes.contains(&name) || past) && !in_reading_run() {
        crate::set_up(&c.data)?;
    }
    let settings = settings(c);
    let cache = BankCache::new();
    let run = ServerRun::new();
    let ctx = Ctx {
        settings: &settings,
        today: chrono::Local::now().date_naive(),
        now: now_text(),
        cache: &cache,
        run: &run,
    };
    if c.json {
        args.insert("format".into(), json!("json"));
    }
    let out = call_tool(&ctx, name, Some(&args));
    if out.is_error {
        bail!("{}", out.text.trim_end());
    }
    if c.json {
        let v: Value = serde_json::from_str(&out.text)?;
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        print!("{}", out.text);
    }
    Ok(0)
}

/// Why `session forget` and `session context` are refused: only the person
/// deletes an archive or a record's context, from their own shell, never an unattended reading run. A pure decision.
fn forget_refusal(session_run: bool) -> Option<String> {
    session_run.then(|| format!(
        "refused: {RUN_ENV} is set, which marks an unattended reading run; only the person deletes a session's archive or a record's context, from their own shell"
    ))
}

/// The arguments of `session mark`.
#[derive(Debug, Default, PartialEq)]
struct MarkArgs {
    data: Option<PathBuf>,
    /// The version the plugin's hook names as its own.
    plugin_version: Option<String>,
    /// What this version does not know: a later plugin may meet an older
    /// program, and its chat is registered all the same.
    ignored: Vec<String>,
}

/// Read `session mark`'s arguments: `--data <folder>` and, from the
/// plugin, `--plugin-version <version>`. A pure decision.
fn mark_args(args: &[String]) -> MarkArgs {
    let mut m = MarkArgs::default();
    let mut rest = args.iter().peekable();
    while let Some(a) = rest.next() {
        let known = a == "--data" || a == "--plugin-version";
        let value = known
            .then(|| rest.next_if(|v| !v.starts_with("--")))
            .flatten()
            .filter(|v| !v.is_empty());
        match (a.as_str(), value) {
            ("--data", Some(v)) => m.data = Some(PathBuf::from(v)),
            ("--plugin-version", v) => m.plugin_version = v.cloned(),
            ("--data", None) => {}
            _ => m.ignored.push(a.clone()),
        }
    }
    m
}

/// Whether `europenny session <args>` is a command line this binary takes,
/// checked without running it: `mark` by its own rule, every other
/// command by its parser. For the plugin's hooks, which name them.
#[cfg(test)]
pub(crate) fn parses(args: &[String]) -> Result<(), String> {
    if args.first().map(String::as_str) == Some("mark") {
        let m = mark_args(&args[1..]);
        return (m.data.is_some() && m.ignored.is_empty())
            .then_some(())
            .ok_or_else(|| {
                format!("session mark takes --data <folder> and --plugin-version <version>, not {args:?}")
            });
    }
    let argv = std::iter::once("europenny session".to_string()).chain(args.iter().cloned());
    Cli::try_parse_from(argv)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `session mark --data <folder>`: the hook. Always exits 0; a problem is
/// one line on stderr. Arguments are read by hand so that even a bad
/// command line never fails the hook.
pub fn run_mark(args: &[String]) -> i32 {
    // Under the reading run's variable the session is registered as the
    // run's own, so neither the sweep nor a later hook queues it.
    let own = in_reading_run();
    let args = mark_args(args);
    if !args.ignored.is_empty() {
        eprintln!(
            "europenny session mark: ignored, not known to this version: {}",
            europenny_facts::one_line(&args.ignored.join(" "))
        );
    }
    let data = match args.data {
        Some(d) => d,
        None => {
            eprintln!(
                "europenny session mark: usage: europenny session mark --data <folder> (hook JSON on stdin); nothing was registered"
            );
            return 0;
        }
    };
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        eprintln!(
            "europenny session mark: reads the hook's JSON from stdin; nothing was registered"
        );
        return 0;
    }
    let mut input = Vec::new();
    let mut stdin = stdin.lock();
    let limit = MAX_HOOK_INPUT as u64 + 1;
    if let Err(e) = (&mut stdin).take(limit).read_to_end(&mut input) {
        eprintln!("europenny session mark: stdin could not be read ({e}); nothing was registered");
        return 0;
    }
    // What is too long is read to its end all the same: the client writes it.
    let _ = std::io::copy(&mut stdin, &mut std::io::sink());
    if field(&input, "hook_event_name").as_deref() == Some(AT_PROMPT) {
        if let Some(told) = at_prompt(data, input, own) {
            // A client that is gone is no failure.
            let _ = writeln!(std::io::stdout(), "{told}");
        }
        return 0;
    }
    let now = now_text();
    let new = new_chat(&input);
    match mark_start_with(&data, &input, &now, own, outside().state.as_deref()) {
        Ok(m) => {
            // Registration first. A starting session learns its own id, or
            // that it is not registered, why and the fix: one line on
            // stdout, which the client shows the session. Then the start
            // brief: the one the last sweep stored (one small file, no
            // store opened), else built now within its deadline. The line
            // stands whatever the brief does.
            // At the first start ever the person is told that europenny is
            // on: only the hook's JSON output reaches the person.
            if let (Some(l), Some(person)) = (&m.line, &m.person) {
                let brief = start_text(&data, m.made, &now, new);
                let more: Vec<&str> = brief.iter().map(String::as_str).collect();
                println!("{}", start_json(person, l, &more));
            } else if let Some(l) = m.line {
                // A newer plugin is said only to a chat that is registered.
                let update = args
                    .plugin_version
                    .filter(|_| m.registered)
                    .and_then(|v| tell_update(&data, &v, env!("CARGO_PKG_VERSION"), &now));
                if let Some((person, model)) = update {
                    let brief = start_text(&data, m.made, &now, new);
                    let more: Vec<&str> =
                        brief.iter().map(String::as_str).chain([&*model]).collect();
                    println!("{}", start_json(&person, &l, &more));
                    return 0;
                }
                println!("{l}");
                let _ = std::io::Write::flush(&mut std::io::stdout());
                if let Some(brief) = start_text(&data, m.made, &now, new) {
                    println!("{brief}");
                }
            }
        }
        Err(e) => {
            let why = europenny_facts::one_line(&e.to_string());
            match start_refusal(&input, &why, own) {
                Some(l) => println!("{l}"),
                None => eprintln!("europenny session mark: {why}; nothing was registered"),
            }
        }
    }
    0
}

/// The event of a message the person sends. The client blocks the message
/// when a hook of it ends with 2: never here.
const AT_PROMPT: &str = "UserPromptSubmit";
/// How long that message may wait for this hook; after it nothing is said.
const PROMPT_DEADLINE: std::time::Duration = std::time::Duration::from_millis(500);

/// What the assistant is told with a message the person sends
/// ([`europenny_mcp::with_message`]), as the hook's JSON output; `None` when
/// there is nothing to say, in a chat a program runs, and when it is late or
/// fails.
/// Registers and writes nothing.
fn at_prompt(data: PathBuf, input: Vec<u8>, own: bool) -> Option<Value> {
    if own {
        return None;
    }
    let told = within(PROMPT_DEADLINE, move || {
        europenny_mcp::with_message(&data, &input, |k| std::env::var_os(k))
    });
    let told = context(AT_PROMPT, &told.ok()??);
    Some(json!({ "hookSpecificOutput": told }))
}

/// A field of the hook's input that is text.
fn field(input: &[u8], name: &str) -> Option<String> {
    let v: Value = serde_json::from_slice(input).ok()?;
    Some(v.get(name)?.as_str()?.to_string())
}

/// What a hook of `event` tells the assistant, in the client's form.
fn context(event: &str, text: &str) -> Value {
    json!({"hookEventName": event, "additionalContext": text})
}

/// The hook's JSON output for a start that tells the person something:
/// `person` is shown to them, the start line and `more` (the brief and what
/// else there is) go to the session. A pure function.
fn start_json(person: &str, line: &str, more: &[&str]) -> Value {
    let all: Vec<&str> = std::iter::once(line).chain(more.iter().copied()).collect();
    json!({
        "systemMessage": person,
        "hookSpecificOutput": context("SessionStart", &all.join("\n")),
    })
}

/// Whether the hook's input reports a new chat, not one that goes on after a
/// compaction or is taken up again.
fn new_chat(input: &[u8]) -> bool {
    let source = field(input, "source");
    !matches!(source.as_deref(), Some("compact" | "resume"))
}

/// [`start_brief_text`], with the offer to set Penny up only when it is due
/// ([`europenny_mcp::offer_once`]).
fn start_text(data: &std::path::Path, made: bool, now: &str, new: bool) -> Option<String> {
    start_brief_text(data, made, now).map(|b| europenny_mcp::offer_once(data, b, new))
}

/// The brief a starting chat is told at `now`: made from the stored facts
/// when there are some (said as of when once they are an hour old), else
/// built now within [`BRIEF_DEADLINE`]. A data folder made by this very
/// call (`made`) is said here, not taken from the store; the whole brief
/// stays within its bound.
fn start_brief_text(data: &std::path::Path, made: bool, now: &str) -> Option<String> {
    match europenny_mcp::read_stored_brief(data) {
        Some(s) => Some(europenny_mcp::stored_brief_text(
            &s,
            now,
            made.then(|| europenny_intake::shown(data)),
            // Not to a chat without a person: it would be told in vain.
            outside()
                .state
                .filter(|_| !europenny_sessions::started_by_program(|k| std::env::var_os(k)))
                .and_then(|state| europenny_sessions::failure_to_tell(&state, data, now)),
        )),
        None => brief_within(data, made, BRIEF_DEADLINE),
    }
}

/// The clients' own folders, by this process's environment.
/// The one place the program looks them up.
pub(crate) fn outside() -> Outside {
    Outside::from_env(|k| std::env::var_os(k))
}

/// Run `f` with what the MCP tools work with.
fn with_ctx<T>(settings: &Settings, now: &str, f: impl FnOnce(&Ctx<'_>) -> T) -> T {
    f(&Ctx {
        settings,
        today: chrono::Local::now().date_naive(),
        now: now.to_string(),
        cache: &BankCache::new(),
        run: &ServerRun::new(),
    })
}

/// Gather the start brief's facts with the sweep's settings and store
/// them for the next chats ([`europenny_mcp::STORED_BRIEF_FILE`]): the
/// sweep's part, with the time it has. Why they could not be gathered or
/// stored, if so.
pub(crate) fn refresh_brief(settings: &Settings, now: &str) -> Result<(), String> {
    let facts = with_ctx(settings, now, europenny_mcp::brief_facts)?;
    europenny_mcp::store_brief(&settings.data_dir, &facts, now)
}

/// Compare the documents handed over in chats with what europenny has, once
/// a sweep has read the chats ([`europenny_mcp::settle_handed_over`]).
pub(crate) fn settle_handed_over(settings: &Settings, now: &str) -> Result<(), String> {
    with_ctx(settings, now, europenny_mcp::settle_handed_over)
}

/// How long the start brief may take before the hook gives up on it.
const BRIEF_DEADLINE: std::time::Duration = std::time::Duration::from_secs(2);

/// The line for a brief that did not come within its deadline.
const BRIEF_LATE: &str =
    "europenny: the record was too slow to summarise at the start; call overview for it.";

/// The start brief of the data folder, built on its own thread and waited
/// for at most `deadline`: the brief, or [`BRIEF_LATE`] when it is late,
/// or `None` when it cannot be built, for any reason, a panic included.
/// The hook still exits 0 and the start line before it stands; a reason
/// goes to stderr in one line. `made`: the data folder was made by this
/// hook, and the brief says so.
fn brief_within(
    data: &std::path::Path,
    made: bool,
    deadline: std::time::Duration,
) -> Option<String> {
    let data = data.to_path_buf();
    let built = within(deadline, move || {
        let settings = Settings::new(&data);
        let cache = BankCache::new();
        let run = ServerRun::new();
        let ctx = Ctx {
            settings: &settings,
            today: chrono::Local::now().date_naive(),
            now: now_text(),
            cache: &cache,
            run: &run,
        };
        europenny_mcp::start_brief(&ctx, made)
    });
    let why = match built {
        Ok(Ok(b)) => return Some(b),
        Err(RecvTimeoutError::Timeout) => return Some(BRIEF_LATE.to_string()),
        Ok(Err(e)) => europenny_facts::one_line(&e),
        Err(RecvTimeoutError::Disconnected) => "it failed".to_string(),
    };
    eprintln!("europenny session mark: no start brief ({why})");
    None
}

/// Run `build` on its own thread and wait for it at most `deadline`;
/// `Disconnected` when it panics or there is no thread.
fn within<T: Send + 'static>(
    deadline: std::time::Duration,
    build: impl FnOnce() -> T + Send + 'static,
) -> Result<T, RecvTimeoutError> {
    let (tx, rx) = std::sync::mpsc::channel();
    let named = std::thread::Builder::new().name("hook".into());
    // Without a thread the sender is gone, which the wait below says.
    let _ = named.spawn(move || {
        let _ = tx.send(build());
    });
    rx.recv_timeout(deadline)
}

fn exec(cli: Cli) -> Result<i32> {
    match cli.cmd {
        Cmd::Sweep {
            common,
            report,
            dry_run,
            quiet,
        } => {
            if in_reading_run() {
                return Ok(0);
            }
            let now = now_text();
            // Only the hooks sweep quietly.
            let starting = quiet.then(crate::background::hook_start).flatten();
            // Every sweep that writes also stores the start brief for the
            // next chats, before it archives: a sweep cut off by the hook's
            // timeout while archiving has refreshed it. A failure there
            // never fails the sweep. The settings are read after the sweep has set the
            // data folder up: a new one gets its folder names there.
            let mut stored: Option<Result<(), String>> = None;
            let rep = sweep_with(&common.data, &now, dry_run, &outside(), &mut || {
                if !dry_run {
                    stored = Some(refresh_brief(&settings(&common), &now));
                }
            });
            let stored = match stored {
                Some(s) => s,
                None if dry_run => Ok(()),
                None => refresh_brief(&settings(&common), &now),
            };
            let compared = match &rep {
                Ok(_) if !dry_run => settle_handed_over(&settings(&common), &now),
                _ => Ok(()),
            };
            if quiet {
                if let Some(id) = &starting {
                    crate::background::start_if_due(&common.data, &outside(), Some(id));
                }
                return Ok(0);
            }
            if let Err(e) = &stored
                && (report || common.json)
            {
                eprintln!(
                    "europenny session sweep: the start brief was not stored ({})",
                    europenny_facts::one_line(e)
                );
            }
            if let Err(e) = &compared {
                eprintln!(
                    "europenny session sweep: the documents handed over were not compared ({})",
                    europenny_facts::one_line(e)
                );
            }
            let rep = rep?;
            if common.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else if report || dry_run {
                print!("{}", rep.render_text());
            }
            Ok(0)
        }
        Cmd::Guide { common } => via_tool(&common, "session_guide", Map::new()),
        Cmd::Recent {
            common,
            words,
            days,
            limit,
        } => {
            let mut a = Map::new();
            a.insert("query".into(), json!(words.join(" ")));
            if let Some(d) = days {
                a.insert("days".into(), json!(d));
            }
            if let Some(l) = limit {
                a.insert("limit".into(), json!(l));
            }
            via_tool(&common, "recent_work", a)
        }
        Cmd::Queue { common, limit } => {
            let mut a = Map::new();
            if let Some(l) = limit {
                a.insert("limit".into(), json!(l));
            }
            via_tool(&common, "session_queue", a)
        }
        Cmd::Digest {
            common,
            session,
            page,
            position,
            offset,
        } => {
            let mut a = Map::new();
            a.insert("session".into(), json!(session));
            for (k, v) in [("page", page), ("position", position), ("offset", offset)] {
                if let Some(v) = v {
                    a.insert(k.into(), json!(v));
                }
            }
            via_tool(&common, "session_digest", a)
        }
        Cmd::Note { common, draft } => {
            let text = if draft == "-" {
                let mut s = String::new();
                std::io::stdin()
                    .read_to_string(&mut s)
                    .context("reading the draft from stdin")?;
                s
            } else {
                std::fs::read_to_string(&draft)
                    .with_context(|| format!("reading the draft {draft}"))?
            };
            let v: Value = toml::from_str(&text).context("the draft is not TOML")?;
            let Value::Object(mut a) = v else {
                bail!("the draft is not a TOML table");
            };
            a.remove("format");
            via_tool(&common, "session_note", a)
        }
        Cmd::Forget {
            common,
            session,
            dry_run,
        } => {
            if let Some(why) = forget_refusal(in_reading_run()) {
                bail!("{why}");
            }
            let rep = forget(&common.data, &session, &now_text(), dry_run)?;
            if common.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                print!("{}", rep.render_text());
            }
            Ok(0)
        }
        Cmd::Context { common, remove } => {
            if let Some(why) = forget_refusal(in_reading_run()) {
                bail!("{why}");
            }
            let rep = old_context(&common.data, &now_text(), remove)?;
            if common.json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                print!("{}", rep.render_text());
            }
            Ok(0)
        }
    }
}

/// `europenny session <command>`.
pub fn run(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("mark") {
        return run_mark(&args[1..]);
    }
    let argv = std::iter::once("europenny session".to_string()).chain(args.iter().cloned());
    match Cli::try_parse_from(argv) {
        Ok(cli) => match exec(cli) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("europenny session: {e:#}");
                1
            }
        },
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() { 2 } else { 0 }
        }
    }
}

#[derive(Parser)]
#[command(
    name = "europenny projects",
    about = "The person's active projects; parked and done ones with --all"
)]
struct ProjectsCli {
    #[command(flatten)]
    common: Common,
    /// Also parked and done projects
    #[arg(long)]
    all: bool,
}

#[derive(Parser)]
#[command(
    name = "europenny project",
    about = "The card of one project, or `project set` to create or change one"
)]
struct ProjectCli {
    #[command(flatten)]
    common: Common,
    /// The project's slug
    slug: String,
}

#[derive(Parser)]
#[command(
    name = "europenny project set",
    about = "Create a project (--create, with --evidence) or change its fields (--change); parking, finishing and reopening only from the person's own shell",
    group(clap::ArgGroup::new("action").required(true).args(["create", "change"]))
)]
struct ProjectSetCli {
    #[command(flatten)]
    common: Common,
    /// Set up a new project; refused when the slug exists, not set up
    /// without evidence
    #[arg(long)]
    create: bool,
    /// Change a project that exists
    #[arg(long)]
    change: bool,
    /// kebab-case, for example car-purchase
    slug: String,
    #[arg(long)]
    title: Option<String>,
    /// One line: what the project is for
    #[arg(long)]
    goal: Option<String>,
    /// active, parked or done
    #[arg(long)]
    state: Option<String>,
    /// Where its files live (repeatable; replaces the list); compared as a
    /// string, never read
    #[arg(long = "where", value_name = "PATH")]
    where_: Vec<String>,
    /// Clear the list of paths
    #[arg(long, conflicts_with = "where_")]
    no_where: bool,
    /// With --state parked or done: why, for example "not a project"
    #[arg(long)]
    reason: Option<String>,
    /// An existing project a new one resembles and is different from
    /// (repeatable)
    #[arg(long = "distinct-from", value_name = "SLUG")]
    distinct_from: Vec<String>,
    /// The session that creates it
    #[arg(long)]
    session: Option<String>,
    /// A decision record (d-...) that the matter came up in (repeatable):
    /// records of two sessions; they stay where they are
    #[arg(long, value_name = "ID")]
    evidence: Vec<String>,
    /// When the undertaking began, as the person said: YYYY-MM-DD or
    /// YYYY-MM ("" clears it on --change); not from an unattended run
    #[arg(long, value_name = "DATE")]
    began: Option<String>,
    /// When the undertaking ended, as the person said; the same form
    #[arg(long, value_name = "DATE")]
    finished: Option<String>,
}

fn report(name: &str, result: Result<Result<i32>, clap::Error>) -> i32 {
    match result {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => {
            eprintln!("{name}: {e:#}");
            1
        }
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() { 2 } else { 0 }
        }
    }
}

#[derive(Parser)]
#[command(
    name = "europenny setup",
    about = "How far the set-up is, with the guide a chat follows; have past chats read"
)]
struct SetupCli {
    #[command(flatten)]
    common: Common,
    /// Read the chats of the last so many days too, from before the install
    /// as well (1 to 365); chats already noted stay as they are
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(i64).range(1..=europenny_sessions::MAX_PAST_DAYS))]
    past_days: Option<i64>,
}

/// `europenny setup [--past-days N]`.
pub fn run_setup(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny setup".to_string()).chain(args.iter().cloned());
    report(
        "europenny setup",
        SetupCli::try_parse_from(argv).map(|c| {
            let mut a = Map::new();
            if let Some(d) = c.past_days {
                a.insert("past_days".into(), json!(d));
            }
            via_tool(&c.common, "setup", a)
        }),
    )
}

/// `europenny projects [--all]`.
pub fn run_projects(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny projects".to_string()).chain(args.iter().cloned());
    report(
        "europenny projects",
        ProjectsCli::try_parse_from(argv).map(|c| {
            let mut a = Map::new();
            if c.all {
                a.insert("all".into(), json!(true));
            }
            via_tool(&c.common, "projects", a)
        }),
    )
}

/// `europenny project <slug>` and `europenny project set <slug> ...`.
pub fn run_project(args: &[String]) -> i32 {
    if args.first().map(String::as_str) == Some("set") {
        let argv =
            std::iter::once("europenny project set".to_string()).chain(args[1..].iter().cloned());
        return report(
            "europenny project set",
            ProjectSetCli::try_parse_from(argv).map(|c| {
                // Under the reading run's variable the profile is unattended:
                // the tool creates and adds context, and refuses parking,
                // finishing and reopening.
                let mut a = Map::new();
                let action = if c.change { "change" } else { "create" };
                a.insert("action".into(), json!(action));
                a.insert("slug".into(), json!(c.slug));
                if !c.distinct_from.is_empty() {
                    a.insert("distinct_from".into(), json!(c.distinct_from));
                }
                if !c.evidence.is_empty() {
                    a.insert("evidence".into(), json!(c.evidence));
                }
                for (k, v) in [
                    ("title", &c.title),
                    ("goal", &c.goal),
                    ("state", &c.state),
                    ("reason", &c.reason),
                    ("session", &c.session),
                    ("began", &c.began),
                    ("finished", &c.finished),
                ] {
                    if let Some(v) = v {
                        a.insert(k.into(), json!(v));
                    }
                }
                if !c.where_.is_empty() || c.no_where {
                    a.insert("where".into(), json!(c.where_));
                }
                via_tool(&c.common, "project_set", a)
            }),
        );
    }
    let argv = std::iter::once("europenny project".to_string()).chain(args.iter().cloned());
    report(
        "europenny project",
        ProjectCli::try_parse_from(argv).map(|c| {
            let mut a = Map::new();
            a.insert("slug".into(), json!(c.slug));
            via_tool(&c.common, "project", a)
        }),
    )
}

/// `europenny decisions [--area a] [--all]` and `europenny decisions confirm`.
pub fn run_decisions(args: &[String]) -> i32 {
    let result = if args.first().map(String::as_str) == Some("confirm") {
        let argv = std::iter::once("europenny decisions confirm".to_string())
            .chain(args[1..].iter().cloned());
        ConfirmCli::try_parse_from(argv).map(|c| {
            if in_reading_run() {
                return Err(anyhow::anyhow!(
                    "refused: {RUN_ENV} is set, which marks an unattended reading run; only the person answers for a record, from their own shell"
                ));
            }
            let mut a = Map::new();
            a.insert("id".into(), json!(c.id));
            a.insert("answer".into(), json!(if c.yes { "yes" } else { "no" }));
            via_tool(&c.common, "decision_confirm", a)
        })
    } else {
        let argv = std::iter::once("europenny decisions".to_string()).chain(args.iter().cloned());
        DecisionsCli::try_parse_from(argv).map(|c| {
            let mut a = Map::new();
            if let Some(ar) = &c.area {
                a.insert("area".into(), json!(ar));
            }
            if c.all {
                a.insert("all".into(), json!(true));
            }
            if c.all_areas {
                a.insert("all_areas".into(), json!(true));
            }
            via_tool(&c.common, "decisions", a)
        })
    };
    match result {
        Ok(Ok(code)) => code,
        Ok(Err(e)) => {
            eprintln!("europenny decisions: {e:#}");
            1
        }
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() { 2 } else { 0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_with_a_bad_command_line_still_exits_zero() {
        assert_eq!(run_mark(&[]), 0);
        assert_eq!(run_mark(&["--nope".into()]), 0);
    }

    /// The first write of a command gives a new folder its names: what it
    /// writes never makes the person's own `Eingang` look like the inbox.
    #[test]
    fn a_first_write_leaves_an_own_eingang_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("papers");
        std::fs::create_dir_all(data.join("Eingang")).unwrap();
        std::fs::write(data.join("Eingang/doc.jpg"), "MINE").unwrap();
        let draft = tmp.path().join("p.toml");
        std::fs::write(&draft, "action = \"none\"\n").unwrap();
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let d = data.to_string_lossy().into_owned();
        // Reading sets nothing up.
        assert!(run_projects(&v(&["--data", &d])) < 2);
        assert!(!data.join("_europenny").exists());
        run(&v(&["note", draft.to_str().unwrap(), "--data", &d]));
        let f = europenny_intake::Folders::of(&data, None, None).unwrap();
        assert_eq!(f.inbox, "inbox");
        assert_eq!(
            std::fs::read(data.join("Eingang/doc.jpg")).unwrap(),
            b"MINE"
        );
    }

    #[test]
    fn command_lines_are_checked_without_running() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parses(&v(&["mark", "--data", "d"])).is_ok());
        assert!(parses(&v(&["mark", "--data"])).is_err());
        assert!(parses(&v(&["mark", "--data", "d", "--json"])).is_err());
        assert!(parses(&v(&["sweep", "--data", "d"])).is_ok());
        assert!(parses(&v(&["sweep", "--data", "d", "--nope"])).is_err());
        assert!(parses(&v(&["nope"])).is_err());
        assert!(parses(&v(&["mark", "--data", "d", "--plugin-version", "1.2.3"])).is_ok());
        let m = mark_args(&v(&[
            "--new",
            "x",
            "--data",
            "d",
            "--plugin-version",
            "1.2.3",
        ]));
        assert_eq!(m.data, Some(PathBuf::from("d")));
        assert_eq!(m.plugin_version.as_deref(), Some("1.2.3"));
        assert_eq!(m.ignored, ["--new", "x"]);
        // A value left out takes no other option for one.
        assert_eq!(
            mark_args(&v(&["--data", "--plugin-version", "1.2.3"])).data,
            None
        );
        assert_eq!(mark_args(&v(&["--data", ""])).data, None);
    }

    #[test]
    fn the_first_start_speaks_to_the_person_and_the_session() {
        let v = start_json("on", "line", &["brief"]);
        assert_eq!(v["systemMessage"], "on");
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
        assert_eq!(v["hookSpecificOutput"]["additionalContext"], "line\nbrief");
    }

    #[test]
    fn a_message_is_told_in_the_clients_form() {
        let v = context(AT_PROMPT, "line");
        assert_eq!(v["hookEventName"], "UserPromptSubmit");
        assert_eq!(v["additionalContext"], "line");
        let of = |s: &str| field(s.as_bytes(), "hook_event_name");
        let named = of("{\"hook_event_name\": \"UserPromptSubmit\"}");
        assert_eq!(named.as_deref(), Some(AT_PROMPT));
        for bad in ["", "{\"hook_event_name\": 1}", "{}"] {
            assert_eq!(of(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_brief_has_a_deadline() {
        use std::time::Duration;
        let late = within(Duration::from_millis(20), || {
            std::thread::sleep(Duration::from_millis(500));
        });
        assert_eq!(late, Err(RecvTimeoutError::Timeout));
        assert_eq!(within(Duration::from_secs(5), || "brief"), Ok("brief"));
        let failed = within(Duration::from_secs(5), || panic!("in the brief"));
        assert_eq!(failed, Err::<(), _>(RecvTimeoutError::Disconnected));
        // A folder that does not exist gives no brief.
        let tmp = tempfile::tempdir().unwrap();
        assert!(brief_within(&tmp.path().join("none"), false, BRIEF_DEADLINE).is_none());
        assert!(!BRIEF_LATE.contains('\n'));
    }

    #[test]
    fn the_hook_sweep_is_quiet() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(parses(&v(&["sweep", "--data", "d", "--quiet"])).is_ok());
        for clash in ["--report", "--dry-run", "--json"] {
            assert!(parses(&v(&["sweep", "--data", "d", "--quiet", clash])).is_err());
        }
        // A sweep that fails prints nothing and exits 0.
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let args = v(&["sweep", "--data", &file.to_string_lossy(), "--quiet"]);
        assert_eq!(run(&args), 0);
        let loud = v(&["sweep", "--data", &file.to_string_lossy()]);
        assert_eq!(run(&loud), 1);
    }

    #[test]
    fn forget_is_the_persons_own_command() {
        assert!(forget_refusal(true).is_some_and(|w| w.contains(RUN_ENV)));
        assert!(forget_refusal(false).is_none());
    }

    #[test]
    fn commands_parse() {
        assert!(Cli::try_parse_from(["s", "sweep", "--data", "d", "--report"]).is_ok());
        assert!(Cli::try_parse_from(["s", "digest", "abc", "--data", "d", "--page", "2"]).is_ok());
        assert!(Cli::try_parse_from(["s", "forget", "abc", "--data", "d", "--dry-run"]).is_ok());
        assert!(Cli::try_parse_from(["s", "forget", "--data", "d"]).is_err());
        assert!(Cli::try_parse_from(["s", "context", "--data", "d"]).is_ok());
        assert!(Cli::try_parse_from(["s", "context", "--data", "d", "--remove"]).is_ok());
        // The one-time renumbering is gone.
        assert!(Cli::try_parse_from(["s", "renumber", "--data", "d"]).is_err());
        // There is no undo.
        assert!(
            Cli::try_parse_from(["s", "forget", "abc", "--data", "d", "--undo", "--dry-run"])
                .is_err()
        );
        assert!(ConfirmCli::try_parse_from(["c", "d-12", "--data", "d", "--yes"]).is_ok());
        assert!(ConfirmCli::try_parse_from(["c", "d-12", "--data", "d"]).is_err());
        assert!(ConfirmCli::try_parse_from(["c", "d-12", "--data", "d", "--yes", "--no"]).is_err());
        assert!(DecisionsCli::try_parse_from(["d", "--data", "d", "--area", "x", "--all"]).is_ok());
        assert!(DecisionsCli::try_parse_from(["d", "--data", "d", "--all-areas"]).is_ok());
        assert!(
            DecisionsCli::try_parse_from(["d", "--data", "d", "--area", "x", "--all-areas"])
                .is_err()
        );
        assert!(
            ProjectSetCli::try_parse_from([
                "p",
                "--change",
                "x",
                "--data",
                "d",
                "--state",
                "done",
                "--reason",
                "not a project",
                "--distinct-from",
                "y",
                "--session",
                "s1",
                "--evidence",
                "d-0123456789",
                "--began",
                "2026-09",
                "--finished",
                "2026-12-05"
            ])
            .is_ok()
        );
        // The person's words count only in a session, not from the shell.
        assert!(
            ProjectSetCli::try_parse_from(["p", "--create", "x", "--quote", "q", "--data", "d"])
                .is_err()
        );
        // Exactly one action.
        assert!(ProjectSetCli::try_parse_from(["p", "x", "--data", "d"]).is_err());
        assert!(
            ProjectSetCli::try_parse_from(["p", "--create", "--change", "x", "--data", "d"])
                .is_err()
        );
        assert!(ProjectSetCli::try_parse_from(["p", "--dismiss", "x", "--data", "d"]).is_err());
    }
}
