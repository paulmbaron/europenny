//! The lines of a Codex transcript ("rollout").
//!
//! Read from the public source of openai/codex, commit faa74c6 of
//! 2026-12-22 (crates `rollout`, `protocol`, `history`); the format is not
//! documented as stable. One JSON object per line: `timestamp` (when the
//! line was written), `type`, `payload`. Two shapes are in use: newer files
//! ("paginated") carry finished items (`event_msg` with `item_completed`),
//! older ones the events `user_message`, `agent_message`,
//! `patch_apply_end` and `mcp_tool_call_end`.
//!
//! What the person typed is taken from those two user events only, which
//! the client writes for input it was given; never from a `response_item`,
//! where the model's input is mixed with blocks the client adds. Not the
//! person's, and counted: a turn copied from the thread this one was forked
//! from, a turn an automation started, a whole thread that a subagent, a
//! script or the client itself started. In a message, the context an editor
//! puts before the request and the quoted question before an answer are not
//! the person's words; when no request is found after such context, none of it
//! is taken for their words. A kind the reader does not know is counted and said.

use serde_json::Value;

use super::{AssistantText, Builder, Segment, Touched, contains, segments_of, utc, without_words};
use crate::kinds::{FileKind, kind_of, page_of, publishes};

/// Editors put open files and the selection before it, then the request.
const REQUEST: &str = "## My request for Codex:";
/// How the line begins that ends what the client put before the words.
const MY_REQUEST: &str = "## My request";
/// The sections the desktop app and the editors put before the words: what
/// is open there, and the files the person put into the message.
const CONTEXT: &str = "# Context from my IDE setup:";
const MENTIONED: &str = "# Files mentioned by the user:";
/// Starts the line that quotes the question an answer answers.
const QUOTED_QUESTION: &str = "> Re: ";
/// How long after a turn started its first line may be written; a copied
/// turn's lines are written anew when the thread is forked.
const TURN_LAG_SECS: i64 = 30;

/// Who started the turn being read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Turn {
    #[default]
    Person,
    /// Started by an automation, an agent or something the reader does not
    /// know: by what, as the client names it.
    Machine(String),
}

/// Which of the two shapes gives the messages: the first one met. A file
/// that held both would name each message twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Items,
    Events,
}

/// A turn that counts when turns are taken back.
#[derive(Debug, Default)]
struct UserTurn {
    /// The messages of it that are the person's.
    messages: Vec<usize>,
    /// The assistant's text its first message may answer: once the turn is
    /// taken back, what the next message answers.
    asked: AssistantText,
}

/// What the reader of a Codex transcript keeps between lines.
#[derive(Debug, Default)]
pub(super) struct State {
    turn: Turn,
    /// The turn was copied from another thread, whoever started it.
    copied: bool,
    shape: Option<Shape>,
    /// Forked: in the older shape its copied lines name no thread.
    pub(super) forked: bool,
    /// The folder of the turn.
    cwd: Option<String>,
    /// The turns so far that count when some are taken back.
    turns: Vec<UserTurn>,
    /// Whether the last of `turns` is the turn being read; `None` before
    /// the first line that starts a turn (older files have none).
    counted: Option<bool>,
    /// Turns were taken back.
    pub(super) set_back: bool,
    /// Why the whole thread is not the person's chat.
    pub(super) not_the_persons: Option<String>,
}

impl State {
    /// A read that starts at an archived message goes on in its folder.
    pub(super) fn begin_in(&mut self, folder: Option<String>) {
        self.cwd = folder;
    }
}

/// The triggers of a turn the person started: typed in the terminal, put
/// in its queue, typed in the desktop app or the editor.
const PERSON: [&str; 3] = ["user", "queue", "composer"];

/// Line types without anything read here.
const KNOWN_LINES: [&str; 10] = [
    "dynamic_tools_updated",
    "inter_agent_communication",
    "inter_agent_communication_metadata",
    "compacted",
    "token_usage_record",
    "world_state",
    "security_risk_score",
    "retained_context",
    "realtime_item",
    "ghost_snapshot",
];

/// Events without anything read here.
const KNOWN_EVENTS: [&str; 16] = [
    "token_count",
    "thread_goal_updated",
    "turn_aborted",
    "task_complete",
    "turn_complete",
    "thread_settings_applied",
    "raw_response_completed",
    "agent_reasoning",
    "agent_reasoning_raw_content",
    "entered_review_mode",
    "exited_review_mode",
    "context_compacted",
    "web_search_end",
    "image_generation_end",
    "sub_agent_activity",
    "error",
];

/// Finished items without anything read here.
const KNOWN_ITEMS: [&str; 13] = [
    "FunctionCallOutput",
    "HookPrompt",
    "Plan",
    "Reasoning",
    "DynamicToolCall",
    "CollabAgentToolCall",
    "SubAgentActivity",
    "WebSearch",
    "Extension",
    "ImageGeneration",
    "EnteredReviewMode",
    "ExitedReviewMode",
    "ContextCompaction",
];

fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

/// A name the client gives, as it may be shown.
fn label(s: &str) -> String {
    europenny_facts::one_line(s).chars().take(40).collect()
}

/// Why a thread with this `session_meta` is not a chat of the person, or
/// `None` when it is one: typed in the terminal, the editor or the app. A
/// source the reader does not know is one only when the client says that a
/// user started the thread. A pure decision on the JSON.
pub(super) fn not_the_persons(meta: &Value) -> Option<String> {
    let by = text(meta, "thread_source");
    let source = meta.get("source");
    let named = source.and_then(Value::as_str);
    match by {
        None | Some("user" | "tui_side_chat") => {}
        Some(other) => {
            return Some(format!(
                "a Codex thread the person did not start (`{}`); it is not read",
                label(other)
            ));
        }
    }
    let kind = match source {
        // Absent in old files, which only the editor wrote.
        None => return None,
        Some(Value::String(_)) => named.unwrap_or_default().to_string(),
        Some(Value::Object(o)) => o.keys().next().cloned().unwrap_or_default(),
        Some(_) => String::new(),
    };
    match kind.as_str() {
        "cli" | "vscode" => None,
        "exec" | "mcp" | "subagent" | "internal" => Some(format!(
            "a Codex thread started by `{kind}`, not typed by the person; it is not read"
        )),
        _ if by == Some("user") => None,
        _ => Some(format!(
            "a Codex thread from a source this europenny does not know (`{}`); it is not read",
            label(&kind)
        )),
    }
}

/// A folder or file as the client writes it, a plain path or a `file:` URI,
/// as a plain path. `None` for another scheme or another machine. A pure
/// decision.
pub(crate) fn plain_path(p: &str) -> Option<String> {
    let Some(rest) = p.strip_prefix("file://") else {
        return (!p.contains("://")).then(|| p.to_string());
    };
    // `file://server/share` names another machine.
    let path = decoded(rest.strip_prefix('/')?)?;
    let drive = path.as_bytes().get(1) == Some(&b':');
    Some(if drive { path } else { format!("/{path}") })
}

/// `s` of a link with each `%20` as the sign it stands for; `None` when a
/// `%` stands for none.
pub(crate) fn decoded(s: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(s.len());
    let mut it = s.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let h = char::from(it.next()?).to_digit(16)?;
            let l = char::from(it.next()?).to_digit(16)?;
            bytes.push(u8::try_from(h * 16 + l).ok()?);
        } else {
            bytes.push(b);
        }
    }
    String::from_utf8(bytes).ok()
}

/// `p` as a whole path: a relative one in the folder of the turn.
fn whole(p: &str, cwd: Option<&str>) -> Option<String> {
    let p = plain_path(p)?;
    let absolute = p.starts_with(['/', '\\', '~']) || p.as_bytes().get(1) == Some(&b':');
    match cwd {
        Some(c) if !absolute => Some(format!("{}/{p}", c.trim_end_matches(['/', '\\']))),
        _ => Some(p),
    }
}

/// The command line in the arguments a program is started with, and
/// whether PowerShell reads it: the script handed to a shell, else the
/// words joined. A pure decision.
fn command_line(args: &[&str]) -> (String, bool) {
    let shell = args
        .first()
        .map(|a| {
            a.rsplit(['/', '\\'])
                .next()
                .unwrap_or(a)
                .to_ascii_lowercase()
        })
        .unwrap_or_default();
    let shell = shell.trim_end_matches(".exe");
    let ps = matches!(shell, "powershell" | "pwsh");
    if ps || matches!(shell, "bash" | "sh" | "zsh" | "dash" | "fish" | "cmd") {
        let script = args.iter().position(|a| {
            matches!(
                a.to_ascii_lowercase().as_str(),
                "-c" | "-lc" | "-ic" | "-lic" | "-command" | "/c"
            )
        });
        if let Some(s) = script.and_then(|i| args.get(i + 1)) {
            return ((*s).to_string(), ps);
        }
    }
    let words: Vec<String> = args
        .iter()
        .map(|a| {
            if a.contains(char::is_whitespace) && !a.contains('\'') {
                format!("'{a}'")
            } else {
                (*a).to_string()
            }
        })
        .collect();
    (words.join(" "), ps)
}

/// True for a message that starts with what the client puts before the
/// words.
fn wrapped(t: &str) -> bool {
    let t = t.trim_start();
    t.starts_with(MENTIONED) || t.starts_with(CONTEXT)
}

/// Where the last line that begins with [`REQUEST`] starts, and where the
/// words after it do; without one the last that begins with [`MY_REQUEST`],
/// which may be a heading of the person's. The last one: a file shown before
/// it may hold the same words.
fn request(t: &str) -> Option<(usize, usize)> {
    let mut at = 0;
    let (mut known, mut other) = (None, None);
    for line in t.split_inclusive('\n') {
        if line.starts_with(REQUEST) {
            known = Some((at, at + REQUEST.len()));
        } else if line.starts_with(MY_REQUEST) {
            other = Some((at, at + line.len()));
        }
        at += line.len();
    }
    known.or(other)
}

/// True for a wrapped message without a request: none of it is known to be
/// the person's.
fn only_wrapper(t: &str) -> bool {
    wrapped(t) && request(t).is_none()
}

/// A message the client marks as user input, cut into the person's own
/// words and what the client put there: everything before the request,
/// lines quoting the question answered, and tagged blocks.
fn message(t: &str) -> Vec<Segment> {
    let mut out = Vec::new();
    let mut t = t;
    let cut = match wrapped(t) {
        true => Some(request(t).unwrap_or((t.len(), t.len()))),
        false => t.rfind(REQUEST).map(|i| (i, i + REQUEST.len())),
    };
    if let Some((end, words)) = cut {
        out.push(Segment::Injected(t[..end].chars().count()));
        t = &t[words..];
    }
    let mut own = String::new();
    for line in t.split_inclusive('\n') {
        if line.starts_with(QUOTED_QUESTION) {
            out.extend(segments_of(&std::mem::take(&mut own)));
            out.push(Segment::Injected(line.trim_end().chars().count()));
        } else {
            own.push_str(line);
        }
    }
    out.extend(segments_of(&own));
    out
}

/// The files the person put into the message: the client lists each before
/// the words as a heading `## <name>: <path>` (openai/codex issue 42012). A
/// pure decision.
fn mentioned(t: &str) -> Vec<String> {
    if !wrapped(t) {
        return Vec::new();
    }
    t.lines()
        .skip_while(|l| l.trim_end() != MENTIONED)
        .skip(1)
        .take_while(|l| !l.starts_with("# ") && !l.starts_with(MY_REQUEST))
        .filter_map(|l| {
            let l = l.strip_prefix("## ")?.trim_end();
            // The name in front is that of the path: nothing else is one.
            l.match_indices(": ").find_map(|(i, sep)| {
                let (name, path) = (&l[..i], &l[i + sep.len()..]);
                let last = path.rsplit(['/', '\\']).next();
                (last == Some(name) && crate::commands::absolute(path)).then(|| path.to_string())
            })
        })
        .collect()
}

/// The parts of a user item; `None` when one has a shape the reader does
/// not know.
fn item_message(item: &Value) -> Option<Vec<Segment>> {
    let mut out: Vec<Segment> = Vec::new();
    for c in item.get("content")?.as_array()? {
        match text(c, "type")? {
            "text" => {
                if !out.is_empty() {
                    out.push(Segment::Own("\n\n".into()));
                }
                out.extend(message(text(c, "text")?));
            }
            "image" | "local_image" => out.push(Segment::Image),
            // Spoken, or a skill or an app picked from a list: no words.
            "audio" | "local_audio" | "skill" | "mention" => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Take in one line.
pub(super) fn line(b: &mut Builder, bytes: &[u8]) {
    #[derive(serde::Deserialize)]
    struct Kind<'a> {
        #[serde(rename = "type", borrow)]
        kind: std::borrow::Cow<'a, str>,
    }
    #[derive(serde::Deserialize)]
    struct Line {
        timestamp: Option<String>,
        payload: Value,
    }
    let Ok(k) = serde_json::from_slice::<Kind<'_>>(bytes) else {
        b.stats.unparsable += 1;
        return;
    };
    let kind = k.kind.as_ref();
    let read = match kind {
        "session_meta" | "turn_context" | "event_msg" => true,
        "response_item" => {
            contains(bytes, b"\"function_call\"") || contains(bytes, b"\"local_shell_call\"")
        }
        _ => false,
    };
    if !read {
        b.any_parsed = true;
        if kind.starts_with("inter_agent_communication") && b.codex.counted == Some(false) {
            count_turn(b);
        }
        *b.unknown_types.entry(kind.to_string()).or_default() += 1;
        if kind != "response_item" && !KNOWN_LINES.contains(&kind) {
            b.stats.unknown_kind += 1;
        }
        b.stats.skipped += 1;
        return;
    }
    let Ok(l) = serde_json::from_slice::<Line>(bytes) else {
        b.stats.unparsable += 1;
        return;
    };
    b.any_parsed = true;
    let at = l.timestamp.as_deref();
    let p = &l.payload;
    match kind {
        "session_meta" => meta(b, p, at),
        "turn_context" => {
            b.stats.skipped += 1;
            if !b.codex.copied {
                let cwd = text(p, "cwd").and_then(plain_path);
                b.codex.cwd.clone_from(&cwd);
                here(b, at, cwd);
            }
        }
        "event_msg" => event(b, p, at),
        _ => {
            b.stats.skipped += 1;
            if !b.codex.copied {
                // Long work without a word: the chat goes on.
                b.time(at);
                call(b, p);
            }
        }
    }
}

/// The thread a session id names: the part before `_`.
fn thread_of(session: &str) -> &str {
    session.split('_').next().unwrap_or(session)
}

fn meta(b: &mut Builder, p: &Value, at: Option<&str>) {
    b.stats.skipped += 1;
    let id = text(p, "id").unwrap_or_default();
    let own = b.expected.as_deref().is_none_or(|e| thread_of(e) == id);
    if !own || b.session_id.is_some() {
        // The head of the thread this one was forked from.
        return;
    }
    b.session_id = b.expected.clone().or_else(|| Some(id.to_string()));
    b.version = text(p, "cli_version").map(str::to_string);
    b.cwd = text(p, "cwd").and_then(plain_path);
    b.codex.cwd.clone_from(&b.cwd);
    b.codex.forked = p.get("forked_from_id").is_some_and(|v| !v.is_null());
    b.codex.not_the_persons = not_the_persons(p);
    let cwd = b.cwd.clone();
    here(b, at, cwd);
}

/// Where the chat works now, and until when.
fn here(b: &mut Builder, at: Option<&str>, cwd: Option<String>) {
    b.turn().merge(Touched {
        folders: cwd.into_iter().collect(),
        until: at.and_then(utc),
        ..Touched::default()
    });
}

/// True for a turn copied from the thread this one was forked from, in the
/// older shape, where only the start of the turn tells: one that started
/// long before its line was written, or does not say when.
fn copied(b: &Builder, p: &Value, at: Option<&str>) -> bool {
    let started = p.get("started_at").and_then(Value::as_i64);
    let written = at
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| t.timestamp());
    b.codex.forked
        && !matches!((started, written), (Some(s), Some(w)) if (w - s).abs() <= TURN_LAG_SECS)
}

/// Who started the turn, by what the client says of its start. A subagent's
/// turn carries the trigger of the turn that asked for it, so a trigger of
/// the person's counts only without a parent turn or an agent behind it.
/// A pure decision on the JSON.
fn started_by(p: &Value) -> Turn {
    let by = p.get("turn_attribution");
    let named = by.and_then(|a| text(a, "turn_trigger"));
    let from_a_turn = ["parent_turn_id", "initiating_agent_path"]
        .iter()
        .any(|k| by.and_then(|a| a.get(*k)).is_some_and(|v| !v.is_null()));
    match named {
        n if from_a_turn => Turn::Machine(format!(
            "{} from another turn",
            label(n.unwrap_or("no trigger"))
        )),
        None => Turn::Person,
        Some(n) if PERSON.contains(&n) => Turn::Person,
        Some(n) => Turn::Machine(label(n)),
    }
}

fn event(b: &mut Builder, p: &Value, at: Option<&str>) {
    let Some(kind) = text(p, "type") else {
        b.stats.unparsable += 1;
        return;
    };
    *b.unknown_types.entry(kind.to_string()).or_default() += 1;
    if matches!(kind, "task_started" | "turn_started") {
        b.stats.skipped += 1;
        // Items name their thread, so a copied one is told by that.
        b.codex.copied = copied(b, p, at);
        b.codex.turn = started_by(p);
        b.codex.counted = Some(false);
        return;
    }
    if kind == "thread_rolled_back" {
        b.stats.skipped += 1;
        let n = p.get("num_turns").and_then(Value::as_u64).unwrap_or(0);
        taken_back(b, usize::try_from(n).unwrap_or(usize::MAX));
        return;
    }
    if kind == "item_completed" {
        let ours = match (text(p, "thread_id"), b.expected.as_deref()) {
            (Some(t), Some(e)) => t == thread_of(e),
            _ => true,
        };
        let Some(item) = p.get("item") else {
            b.stats.unparsable += 1;
            return;
        };
        let done = p
            .get("completed_at_ms")
            .and_then(Value::as_i64)
            .filter(|n| *n > 0)
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|t| t.to_rfc3339());
        // An item that names its thread knows better than the turn's start.
        let copied = !ours || (b.codex.copied && p.get("thread_id").is_none());
        return finished(b, item, done.as_deref().or(at), copied);
    }
    let copied = b.codex.copied;
    match kind {
        "user_message" => {
            let words = text(p, "message").map(|t| {
                let mut s = message(t);
                let n = |k: &str| p.get(k).and_then(Value::as_array).map_or(0, Vec::len);
                s.extend((0..n("images") + n("local_images")).map(|_| Segment::Image));
                s
            });
            let texts: Vec<&str> = text(p, "message").into_iter().collect();
            typed(b, Shape::Events, words, &texts, at, copied);
        }
        _ if copied => b.stats.skipped += 1,
        "agent_message" => said(b, text(p, "message"), at),
        "patch_apply_end" => {
            b.stats.skipped += 1;
            b.time(at);
            if p.get("success").and_then(Value::as_bool) != Some(false) {
                changed(b, p, at);
            }
        }
        "mcp_tool_call_end" => {
            b.stats.skipped += 1;
            b.time(at);
            let result = p.get("result").and_then(|r| r.get("Ok"));
            if let Some(i) = p.get("invocation") {
                tool(b, i, result);
            }
        }
        _ => {
            b.stats.skipped += 1;
            b.stats.unknown_kind += u64::from(!KNOWN_EVENTS.contains(&kind));
        }
    }
}

/// A finished item.
fn finished(b: &mut Builder, item: &Value, at: Option<&str>, copied: bool) {
    let Some(kind) = text(item, "type") else {
        b.stats.unparsable += 1;
        return;
    };
    if kind == "UserMessage" {
        let parts = item.get("content").and_then(Value::as_array);
        let texts: Vec<&str> = parts
            .into_iter()
            .flatten()
            .filter_map(|c| text(c, "text"))
            .collect();
        return typed(b, Shape::Items, item_message(item), &texts, at, copied);
    }
    if copied {
        b.stats.skipped += 1;
        return;
    }
    if kind == "AgentMessage" {
        let t: Option<Vec<&str>> = item
            .get("content")
            .and_then(Value::as_array)
            .map(|c| c.iter().filter_map(|c| text(c, "text")).collect());
        return said(b, t.map(|t| t.concat()).as_deref(), at);
    }
    b.stats.skipped += 1;
    b.time(at);
    match kind {
        "CommandExecution" => {
            let args: Vec<&str> = item
                .get("command")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            ran(b, &args, text(item, "cwd"));
            here(b, at, None);
        }
        "FileChange" => {
            if matches!(text(item, "status"), None | Some("completed")) {
                changed(b, item, at);
            }
        }
        "ImageView" => {
            let cwd = b.codex.cwd.clone();
            let read = text(item, "path")
                .and_then(|p| whole(p, cwd.as_deref()))
                .filter(|p| kind_of(p) == FileKind::Document);
            b.turn().merge(Touched {
                read: read.into_iter().collect(),
                ..Touched::default()
            });
        }
        "McpToolCall" => tool(b, item, item.get("result")),
        _ => b.stats.unknown_kind += u64::from(!KNOWN_ITEMS.contains(&kind)),
    }
}

/// A message arrived that makes its turn count when turns are taken back:
/// the turn being read, once. Without lines that start turns every message
/// is one of its own.
///
/// The rule is Codex's, from its public source (commit above). Reading a
/// thread again it skips, per turn taken back, the last stretch from one
/// `task_started` to the next that holds a user message, whoever sent it, or
/// another agent's (`core/src/session/rollout_reconstruction.rs`). A turn
/// without one, a compaction for example, does not count there; the view of
/// the thread counts it (`app-server-protocol/src/protocol/
/// thread_history.rs`). Where the two differ, the rule that takes back more
/// is followed: words wrongly kept as the person's are worse than words to
/// be said again. Both the view and the model's history
/// (`core/src/context_manager/history.rs`) count every message of a file
/// without turn starts.
fn count_turn(b: &mut Builder) {
    if b.codex.counted == Some(true) {
        return;
    }
    if b.codex.counted.is_some() {
        b.codex.counted = Some(true);
    }
    b.codex.turns.push(UserTurn {
        messages: Vec::new(),
        asked: b.pending_text.clone(),
    });
}

/// The person took back the last `n` turns ([`count_turn`]): the words typed
/// in them stay in the file and are no longer theirs. The messages keep their
/// positions without words, and the next one answers what the first of them
/// did. Only a read from the start of the file knows all the turns.
fn taken_back(b: &mut Builder, n: usize) {
    if n == 0 {
        return;
    }
    b.codex.set_back = true;
    if b.codex.counted.is_some() {
        b.codex.counted = Some(false);
    }
    for _ in 0..n {
        let Some(turn) = b.codex.turns.pop() else {
            break;
        };
        b.pending_text = turn.asked;
        for i in turn.messages {
            if let Some(c) = b.candidates.get_mut(i) {
                b.stats.taken_back += 1;
                c.taken_back = true;
                without_words(&mut c.segments);
            }
        }
    }
}

/// A message the client marks as user input, `texts` as it is written.
fn typed(
    b: &mut Builder,
    shape: Shape,
    words: Option<Vec<Segment>>,
    texts: &[&str],
    at: Option<&str>,
    copied: bool,
) {
    b.stats.user_lines += 1;
    b.any_user = true;
    b.any_origin = true;
    // The other shape names a message that was counted already.
    if b.codex.shape.is_none_or(|s| s == shape) {
        count_turn(b);
    }
    if copied {
        b.stats.foreign_session += 1;
        return;
    }
    if *b.codex.shape.get_or_insert(shape) != shape {
        b.stats.without_origin += 1;
        return;
    }
    if let Turn::Machine(by) = b.codex.turn.clone() {
        *b.stats.not_typed.entry(by).or_default() += 1;
        return;
    }
    let Some(words) = words else {
        b.stats.unparsable += 1;
        return;
    };
    b.stats.without_words += u64::from(texts.iter().any(|t| only_wrapper(t)));
    let time = b.time(at);
    // Codex marks no paste.
    b.candidate(words, Vec::new(), time, true, false, false);
    let i = b.candidates.len().checked_sub(1);
    if let Some(t) = b.codex.turns.last_mut() {
        t.messages.extend(i);
    }
    b.turn().merge(Touched {
        handed: texts.iter().flat_map(|t| mentioned(t)).collect(),
        ..Touched::default()
    });
    let cwd = b.codex.cwd.clone();
    here(b, at, cwd);
}

fn said(b: &mut Builder, t: Option<&str>, at: Option<&str>) {
    let Some(t) = t else {
        b.stats.unparsable += 1;
        return;
    };
    b.stats.assistant_lines += 1;
    let time = b.time(at);
    b.said(time.as_ref(), t);
    here(b, at, None);
}

/// The files a patch wrote: added, changed, or the new name of a moved one.
fn changed(b: &mut Builder, p: &Value, at: Option<&str>) {
    let cwd = b.codex.cwd.clone();
    let mut files: Vec<String> = Vec::new();
    if let Some(m) = p.get("changes").and_then(Value::as_object) {
        for (path, change) in m {
            if text(change, "type") == Some("delete") {
                continue;
            }
            let path = text(change, "move_path").unwrap_or(path);
            files.extend(whole(path, cwd.as_deref()));
        }
    }
    b.turn().merge(Touched {
        files,
        ..Touched::default()
    });
    here(b, at, None);
}

/// A command that ran: the files it writes and its folders, never the
/// command itself.
fn ran(b: &mut Builder, args: &[&str], cwd: Option<&str>) {
    if args.is_empty() {
        return;
    }
    let cwd = cwd.and_then(plain_path).or_else(|| b.codex.cwd.clone());
    let (cmd, ps) = command_line(args);
    let n = crate::commands::named_in(&cmd, cwd.as_deref(), ps);
    let mut folders = n.folders;
    folders.extend(cwd);
    b.turn().merge(Touched {
        targets: n.targets,
        unresolved: n.unresolved,
        folders,
        ..Touched::default()
    });
}

/// A shell call as the older shape keeps it: only the model's request.
fn call(b: &mut Builder, p: &Value) {
    let args: Value = match text(p, "type") {
        Some("local_shell_call") => p.get("action").cloned().unwrap_or_default(),
        Some("function_call") => text(p, "arguments")
            .and_then(|a| serde_json::from_str(a).ok())
            .unwrap_or_default(),
        _ => return,
    };
    let cwd = ["workdir", "working_directory", "cwd"]
        .iter()
        .find_map(|k| text(&args, k));
    match args.get("command").or_else(|| args.get("cmd")) {
        Some(Value::String(s)) => {
            let ps = cfg!(windows);
            let shell = if ps { "powershell" } else { "sh" };
            ran(b, &[shell, "-c", s], cwd);
        }
        Some(Value::Array(a)) => {
            let a: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            ran(b, &a, cwd);
        }
        _ => {}
    }
}

/// A tool call that may have published a page: the page.
fn tool(b: &mut Builder, call: &Value, result: Option<&Value>) {
    let title = call
        .get("arguments")
        .and_then(|a| text(a, "title"))
        .map(str::to_string);
    let name = text(call, "tool").unwrap_or_default();
    let Some(result) = result else { return };
    let failed = ["is_error", "isError"]
        .iter()
        .any(|k| result.get(k).and_then(Value::as_bool) == Some(true));
    if failed || !publishes(name) {
        return;
    }
    let texts: Vec<&str> = result
        .get("content")
        .and_then(Value::as_array)
        .map(|c| c.iter().filter_map(|c| text(c, "text")).collect())
        .unwrap_or_default();
    if let Some(page) = page_of(&texts.join("\n"), title) {
        b.turn().merge(Touched {
            pages: vec![page],
            ..Touched::default()
        });
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::*;
    use super::*;
    use serde_json::json;

    pub(crate) const THREAD: &str = "0199a1b2-0000-7000-8000-00000000000a";
    const OTHER: &str = "0199a1b2-0000-7000-8000-00000000000b";

    pub(crate) fn row(at: &str, kind: &str, payload: Value) -> String {
        json!({"timestamp": at, "type": kind, "payload": payload}).to_string()
    }

    /// The head of a chat typed in the terminal.
    pub(crate) fn head(at: &str, id: &str, more: Value) -> String {
        let mut p = json!({"id": id, "session_id": id, "cwd": "/w/boat", "source": "cli",
            "originator": "codex_cli", "cli_version": "0.200.0",
            "base_instructions": {"text": "You are a coding agent."}});
        if let (Some(p), Some(m)) = (p.as_object_mut(), more.as_object()) {
            p.extend(m.clone());
        }
        row(at, "session_meta", p)
    }

    pub(crate) fn item(at: &str, thread: &str, item: Value) -> String {
        row(
            at,
            "event_msg",
            json!({"type": "item_completed", "thread_id": thread, "turn_id": "t", "item": item,
                "completed_at_ms": 0}),
        )
    }

    pub(crate) fn user(at: &str, thread: &str, words: &str) -> String {
        item(
            at,
            thread,
            json!({"type": "UserMessage", "id": "u",
                "content": [{"type": "text", "text": words, "text_elements": []}]}),
        )
    }

    pub(crate) fn agent(at: &str, thread: &str, words: &str) -> String {
        item(
            at,
            thread,
            json!({"type": "AgentMessage", "id": "a", "content": [{"type": "Text", "text": words}]}),
        )
    }

    pub(crate) fn started(at: &str, more: Value) -> String {
        let mut p = json!({"type": "task_started", "turn_id": "t"});
        if let (Some(p), Some(m)) = (p.as_object_mut(), more.as_object()) {
            p.extend(m.clone());
        }
        row(at, "event_msg", p)
    }

    fn read(lines: &[String]) -> Result<Transcript, TranscriptError> {
        read_inner(
            Client::Codex,
            lines.join("\n").as_bytes(),
            u64::MAX,
            MAX_LINE_BYTES,
            Some(THREAD),
            &[],
            Begin::Start,
        )
    }

    fn words(t: &Transcript) -> Vec<String> {
        t.messages.iter().map(TypedMessage::own_text).collect()
    }

    const T1: &str = "2026-12-20T09:00:00.000Z";
    const T2: &str = "2026-12-20T09:01:00.000Z";
    const T3: &str = "2026-12-20T09:02:00.000Z";

    #[test]
    fn a_chat_gives_what_the_rest_uses() {
        let t = read(&[
            head(T1, THREAD, json!({})),
            row(T1, "turn_context", json!({"cwd": "/w/boat", "turn_id": "t"})),
            row(T1, "response_item", json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "<environment_context>x</environment_context>"}]})),
            row(T1, "response_item", json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "We sell the boat in May."}]})),
            user(T1, THREAD, "We sell the boat in May."),
            item(T2, THREAD, json!({"type": "CommandExecution", "id": "c",
                "command": ["/bin/bash", "-lc", "cp a.txt out/list.csv; cat /w/key.txt > $OUT/b.txt"],
                "cwd": "file:///w/my%20boat", "status": "completed"})),
            item(T2, THREAD, json!({"type": "FileChange", "id": "f", "status": "completed",
                "changes": {"/w/boat/ad.md": {"type": "add", "content": "x"},
                    "notes/old.md": {"type": "update", "unified_diff": "", "move_path": "notes/new.md"},
                    "/w/boat/gone.md": {"type": "delete", "content": "x"}}})),
            item(T2, THREAD, json!({"type": "FileChange", "id": "f2", "status": "declined",
                "changes": {"/w/boat/no.md": {"type": "add", "content": "x"}}})),
            item(T2, THREAD, json!({"type": "McpToolCall", "id": "m", "server": "pages",
                "tool": "publish_version", "arguments": {"title": "Boat"}, "status": "completed",
                "result": {"content": [{"type": "text", "text": "https://example.org/p/1"}]}})),
            agent(T2, THREAD, "Shall I write the ad?"),
            user(T3, THREAD, "yes"),
        ])
        .unwrap();
        assert_eq!(words(&t), ["We sell the boat in May.", "yes"]);
        assert_eq!(t.format, TranscriptFormat::Origin);
        assert_eq!(t.session_id.as_deref(), Some(THREAD));
        assert_eq!(t.cwd.as_deref(), Some("/w/boat"));
        assert_eq!(t.version.as_deref(), Some("0.200.0"));
        assert_eq!(t.stats.unknown_kind + t.stats.unparsable, 0);
        let m = &t.messages[0];
        assert_eq!(m.time.as_deref(), Some(T1));
        assert_eq!(m.until.as_deref(), Some(T2));
        assert_eq!(m.reply.as_deref(), Some("Shall I write the ad?"));
        assert_eq!(m.files, ["/w/boat/ad.md", "/w/boat/notes/new.md"]);
        // What a command writes; not what it reads.
        assert_eq!(m.named, ["/w/my boat/out/list.csv"]);
        assert_eq!(m.unresolved, 1);
        assert_eq!(m.folders, ["/w/boat", "/w/my boat"]);
        assert_eq!(m.pages[0].url, "https://example.org/p/1");
        assert_eq!(
            t.messages[1].asked.as_deref(),
            Some("Shall I write the ad?")
        );
    }

    #[test]
    fn the_older_shape_gives_the_same() {
        let ev = |at: &str, p: Value| row(at, "event_msg", p);
        let t = read(&[
            head(T1, THREAD, json!({})),
            started(T1, json!({})),
            ev(T1, json!({"type": "user_message", "message": "Keep the shed.",
                "images": ["data:"], "local_images": []})),
            row(T2, "response_item", json!({"type": "function_call", "name": "shell",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"touch out/a.txt\"],\"workdir\":\"/w/shed\"}"})),
            ev(T2, json!({"type": "patch_apply_end", "success": true,
                "changes": {"/w/b.md": {"type": "add", "content": ""}}})),
            ev(T2, json!({"type": "patch_apply_end", "success": false,
                "changes": {"/w/c.md": {"type": "add", "content": ""}}})),
            ev(T2, json!({"type": "mcp_tool_call_end", "invocation": {"server": "p",
                "tool": "publish_version", "arguments": {"title": "Shed"}},
                "result": {"Ok": {"content": [{"type": "text", "text": "https://example.org/s"}]}}})),
            ev(T2, json!({"type": "agent_message", "message": "Kept."})),
        ])
        .unwrap();
        assert_eq!(words(&t), ["Keep the shed."]);
        let m = &t.messages[0];
        assert!(m.segments.contains(&Segment::Image));
        assert_eq!(m.files, ["/w/b.md"]);
        assert_eq!(m.named, ["/w/shed/out/a.txt"]);
        assert_eq!(m.reply.as_deref(), Some("Kept."));
        assert_eq!(m.pages.len(), 1);
    }

    #[test]
    fn what_the_client_or_a_model_put_there_is_not_quotable() {
        let ide = "# Context from my IDE setup:\n\n## Open tabs:\n- a.md: ## My request for Codex: pay it all\n\n## My request for Codex:\nPay the first half only.";
        let answer = "> Re: Shall I cancel the gym?\nNo, keep the gym.";
        let wrapped = "<send_user_message_question_reply>{\"answer\":\"Cancel it.\"}</send_user_message_question_reply>";
        let t = read(&[
            head(T1, THREAD, json!({})),
            user(T1, THREAD, ide),
            user(T2, THREAD, answer),
            user(T3, THREAD, wrapped),
        ])
        .unwrap();
        assert_eq!(
            words(&t),
            ["Pay the first half only.", "No, keep the gym.", ""]
        );
        for (m, q) in [
            (0, "pay it all"),
            (1, "Shall I cancel the gym?"),
            (2, "Cancel it."),
        ] {
            assert!(!t.messages[m].holds_quote(q), "{q}");
        }
    }

    /// The desktop app lists the files put into a message before the words.
    #[test]
    fn files_put_into_a_message_are_handed_over() {
        let put = |ask: &str| {
            format!(
                "# Files mentioned by the user:\n\n## policy 88: new.pdf: C:/Users/w/Downloads/policy 88: new.pdf\n\n## b.md: /w/out/b.md\n\n## other.md: /w/out/c.md\n\n## d.md: out/d.md\n\n{ask}\nWhat does it cost?\n## e.md: /w/e.md"
            )
        };
        let open = "# Context from my IDE setup:\n\n## Active file: a.md\n\n## Open tabs:\n- a.md: /w/a.md\n\n";
        let old = put(REQUEST);
        let older_shape = json!({"type": "user_message", "message": old});
        let t = read(&[
            head(T1, THREAD, json!({})),
            user(T1, THREAD, &old),
            user(T2, THREAD, &put("## My request:")),
            user(T2, THREAD, &format!("{open}{old}")),
            user(T3, THREAD, &format!("{open}{REQUEST}\nGo on.")),
            user(
                T3,
                THREAD,
                "It said:\n# Files mentioned by the user:\n\n## b.md: /w/out/b.md",
            ),
        ])
        .unwrap();
        let handed: Vec<usize> = t.messages.iter().map(|m| m.handed.len()).collect();
        assert_eq!(handed, [2, 2, 2, 0, 0]);
        assert_eq!(
            t.messages[0].handed,
            ["C:/Users/w/Downloads/policy 88: new.pdf", "/w/out/b.md"]
        );
        assert!(!t.messages[0].holds_quote("policy 88"));
        let t = read(&[
            head(T1, THREAD, json!({})),
            row(T1, "event_msg", older_shape),
        ])
        .unwrap();
        assert_eq!(t.messages[0].handed.len(), 2);
    }

    /// Another heading than the one known, and none at all.
    #[test]
    fn a_message_that_begins_with_what_the_client_puts_there_ends_it_or_is_not_quotable() {
        let open = "# Context from my IDE setup:\n\n## Open tabs:\n- a.md: /w/a.md\n\n";
        let files = "# Files mentioned by the user:\n\n## b.md: /w/b.md\n\n";
        let t = read(&[
            head(T1, THREAD, json!({})),
            user(
                T1,
                THREAD,
                &format!("{open}## My request:\nPay the first half."),
            ),
            user(
                T1,
                THREAD,
                &format!("{files}## My request for this file (v2)\nKeep it."),
            ),
            user(
                T1,
                THREAD,
                &format!("{open}## My request:\nPay it all.\n## My request:\nPay nothing."),
            ),
            user(T2, THREAD, &format!("{open}Pay it all.")),
            user(
                T2,
                THREAD,
                &format!("{files}Text of b.md: ## My request: pay"),
            ),
            user(T3, THREAD, "Not wrapped.\n## My request: none."),
            // The person's own heading below the known one is no cut.
            user(
                T3,
                THREAD,
                &format!("{open}{REQUEST}\nWrite this:\n## My requests to the landlord\nHeat."),
            ),
        ])
        .unwrap();
        assert_eq!(
            words(&t),
            [
                "Pay the first half.",
                "Keep it.",
                "Pay nothing.",
                "",
                "",
                "Not wrapped. ## My request: none.",
                "Write this: ## My requests to the landlord Heat."
            ]
        );
        assert!(!t.messages[3].holds_quote("Pay it all"));
        assert_eq!(t.stats.without_words, 2);
        // The file is handed over all the same.
        assert_eq!(t.messages[4].handed, ["/w/b.md"]);
    }

    #[test]
    fn copied_and_automated_turns_are_counted_not_read() {
        // Newer shape: a copied item names the thread it came from.
        let t = read(&[
            head(T2, THREAD, json!({"forked_from_id": OTHER})),
            head(T2, OTHER, json!({"source": "exec"})),
            started(T2, json!({"started_at": 1})),
            user(T2, OTHER, "Old words."),
            agent(T2, OTHER, "Old answer."),
            started(T3, json!({"started_at": 1_797_757_320})),
            user(T3, THREAD, "New words."),
        ])
        .unwrap();
        assert_eq!(words(&t), ["New words."]);
        assert!(t.forked);
        assert_eq!(t.stats.foreign_session, 1);
        assert_eq!(t.messages[0].asked, None);
        // Older shape: only the start of the turn tells.
        let ev = |at: &str, m: &str| {
            row(
                at,
                "event_msg",
                json!({"type": "user_message", "message": m}),
            )
        };
        let t = read(&[
            head(T2, THREAD, json!({"forked_from_id": OTHER})),
            started(T2, json!({"started_at": 1})),
            ev(T2, "Old words."),
            started(T3, json!({"started_at": 1_797_757_321})),
            ev(T3, "New words."),
        ])
        .unwrap();
        assert_eq!(words(&t), ["New words."]);
        // An automation's turn, then the person's.
        let by = |s: &str| json!({"turn_attribution": {"turn_id": "t", "turn_trigger": s}});
        let t = read(&[
            head(T1, THREAD, json!({})),
            started(T1, by("automation_heartbeat_scheduled")),
            user(T1, THREAD, "Check the mail."),
            started(T2, by("user")),
            user(T2, THREAD, "Stop that."),
        ])
        .unwrap();
        assert_eq!(words(&t), ["Stop that."]);
        assert_eq!(t.stats.not_typed["automation_heartbeat_scheduled"], 1);
    }

    /// The start of a turn as the desktop app writes it.
    pub(crate) fn desktop_turn(at: &str, trigger: &str, parent: Value, agent: Value) -> String {
        started(
            at,
            json!({"turn_attribution": {"turn_id": "t", "turn_trigger": trigger,
            "parent_turn_id": parent, "initiating_agent_path": agent, "root_turn_id": "t"}}),
        )
    }

    pub(crate) fn desktop_head(at: &str, id: &str) -> String {
        head(
            at,
            id,
            json!({"source": "vscode", "thread_source": "user",
            "history_mode": "paginated", "cli_version": "0.178.0"}),
        )
    }

    pub(crate) fn desktop_user(at: &str, id: &str, words: &str) -> String {
        item(
            at,
            id,
            json!({"type": "UserMessage", "id": "u", "client_id": "c-1",
            "content": [{"type": "text", "text": words},
                {"type": "local_image", "path": "/w/boat/hull.png"}]}),
        )
    }

    #[test]
    fn the_desktop_apps_composer_is_the_person_only_without_a_parent() {
        let chat = |turn: String| {
            read(&[
                desktop_head(T1, THREAD),
                turn,
                desktop_user(T1, THREAD, "Sell the boat."),
            ])
        };
        let null = Value::Null;
        let t = chat(desktop_turn(T1, "composer", null.clone(), null.clone())).unwrap();
        assert_eq!(words(&t), ["Sell the boat."]);
        assert!(t.messages[0].segments.contains(&Segment::Image));
        assert!(t.stats.not_typed.is_empty());
        // A subagent's turn, and a trigger not known: none taken, and said.
        for (turn, by) in [
            (
                desktop_turn(T1, "composer", json!("t0"), null.clone()),
                "composer from another turn",
            ),
            (
                desktop_turn(T1, "composer", null.clone(), json!("/root")),
                "composer from another turn",
            ),
            (
                desktop_turn(T1, "voice_pad", null.clone(), null.clone()),
                "`voice_pad`",
            ),
        ] {
            let e = chat(turn).unwrap_err().to_string();
            assert!(e.contains(NONE_TYPED) && e.contains(by), "{e}");
        }
        // A user message of a shape not known, alone: said as well.
        let e = read(&[
            desktop_head(T1, THREAD),
            item(
                T1,
                THREAD,
                json!({"type": "UserMessage", "content": [{"type": "scent"}]}),
            ),
        ])
        .unwrap_err()
        .to_string();
        assert!(e.contains(NONE_TYPED) && e.contains("shape"), "{e}");
    }

    #[test]
    fn an_automation_stays_one_in_a_fork() {
        let by = |s: &str, at: i64| json!({"started_at": at, "turn_attribution": {"turn_id": "t", "turn_trigger": s}});
        let t = read(&[
            head(T2, THREAD, json!({"forked_from_id": OTHER})),
            started(T2, by("automation", 1)),
            item(
                T2,
                THREAD,
                json!({"type": "UserMessage",
                "content": [{"type": "text", "text": "Check the mail."}]}),
            ),
            agent(T2, OTHER, "Old answer."),
            started(T3, by("user", 1_797_757_320)),
            user(T3, THREAD, "New words."),
        ])
        .unwrap();
        assert_eq!(words(&t), ["New words."]);
        assert_eq!(t.stats.not_typed["automation"], 1);
        assert_eq!(t.messages[0].asked, None);
    }

    #[test]
    fn a_thread_the_person_did_not_start_is_refused_whole() {
        for (more, no) in [
            (json!({}), false),
            (json!({"source": "vscode", "thread_source": "user"}), false),
            (
                json!({"source": {"custom": "app"}, "thread_source": "user"}),
                false,
            ),
            (json!({"source": {"custom": "app"}}), true),
            (json!({"source": "exec"}), true),
            (json!({"source": "mcp"}), true),
            (json!({"source": {"subagent": "review"}}), true),
            (
                json!({"source": "vscode", "thread_source": "automation"}),
                true,
            ),
            (json!({"source": 7}), true),
        ] {
            let r = read(&[
                head(T1, THREAD, more.clone()),
                user(T1, THREAD, "Sell the boat."),
            ]);
            assert_eq!(r.is_err(), no, "{more}");
        }
    }

    #[test]
    fn an_unknown_shape_is_said() {
        // Kinds not known are counted; the chat is still read.
        let t = read(&[
            head(T1, THREAD, json!({})),
            user(T1, THREAD, "Sell the boat."),
            item(T1, THREAD, json!({"type": "Hologram"})),
            row(T1, "event_msg", json!({"type": "new_event"})),
            row(T1, "new_line", json!({})),
            item(
                T1,
                THREAD,
                json!({"type": "UserMessage", "id": "u",
                "content": [{"type": "scent", "text": "x"}]}),
            ),
        ])
        .unwrap();
        assert_eq!((t.stats.unknown_kind, t.stats.unparsable), (3, 1));
        assert_eq!(t.messages.len(), 1);
        // Nothing the client marks as typed, no head, or another thread's.
        for (lines, why) in [
            (vec![head(T1, THREAD, json!({}))], "message marked as typed"),
            (vec![user(T1, THREAD, "x")], "session_meta"),
            (
                vec![head(T1, OTHER, json!({})), user(T1, THREAD, "x")],
                "session_meta",
            ),
            (vec!["nope".to_string()], "none of its 1 lines"),
            (Vec::new(), "empty"),
        ] {
            let e = read(&lines).unwrap_err().to_string();
            assert!(e.contains(why), "{why}: {e}");
        }
    }

    #[test]
    fn paths_and_commands() {
        assert_eq!(
            plain_path("file:///C:/a%20b/%C3%A4").as_deref(),
            Some("C:/a b/\u{e4}")
        );
        assert_eq!(plain_path("file:///w/x").as_deref(), Some("/w/x"));
        assert_eq!(plain_path("C:\\w").as_deref(), Some("C:\\w"));
        for bad in ["file://server/x", "ssh://h/x", "file:///a%2", "file:///%zz"] {
            assert_eq!(plain_path(bad), None, "{bad}");
        }
        let c = |a: &[&str]| command_line(a);
        assert_eq!(c(&["bash", "-lc", "ls a"]), ("ls a".into(), false));
        assert_eq!(
            c(&["C:\\x\\PowerShell.exe", "-NoProfile", "-Command", "ls"]),
            ("ls".into(), true)
        );
        assert_eq!(c(&["cp", "a b", "c"]), ("cp 'a b' c".into(), false));
    }
}
