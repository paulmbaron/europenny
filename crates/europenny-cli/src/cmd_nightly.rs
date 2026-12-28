//! `europenny nightly`: the files of the run without the person. With
//! `--at-start` they lie in the person's state folder, and it switches on that
//! the run starts in the background when a chat starts
//! (`europenny_sessions::claim`); nothing in the data folder is run then.
//! Else they lie in `_europenny/nightly/`, and it prints the lines that have the system's scheduler start it. It
//! registers nothing with the system: the person, or a chat on their word,
//! runs the lines it prints.
//!
//! The run script finds its prompt and `mcp.json` beside itself and names the
//! folder of `claude`, in the state folder also the data folder. These, `mcp.json` and the printed lines are each quoted by
//! the rules of what reads them. The texts for every system are pure functions, tested on
//! all of them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use europenny_intake::{JournalEntry, JournalLock, shown};
use europenny_sessions::{
    EVERY_DAYS, MAX_EVERY_DAYS, NIGHTLY_DIR, REPORTS_DIR, RUN_ENV, STATE_ENV, every,
    in_reading_run, now_text, run_folder, server_command, switch_off, switch_on,
};
use serde::Serialize;
use serde_json::json;

/// The prompt of the run.
const PROMPT: &str = include_str!("../../../docs/NIGHTLY-PROMPT.md");

#[derive(Parser, Debug)]
#[command(
    name = "europenny nightly",
    about = "Write the files of the run that catches up without you. With --at-start it runs in the background when a chat starts and chats, or new or changed files, wait to be read, from files in your own settings folder; else the files go into _europenny/nightly/ and the lines for your system's scheduler are printed. Nothing is registered with the system"
)]
struct Cli {
    /// The data folder
    #[arg(long)]
    data: PathBuf,
    /// Switch it on: a run starts in the background when a chat starts and
    /// chats, or new or changed files, wait to be read; on this computer only
    #[arg(long, conflicts_with_all = ["at_start_off", "hour"])]
    at_start: bool,
    /// With --at-start: at most every so many days, 1 to 14
    #[arg(long, value_name = "N", default_value_t = EVERY_DAYS, requires = "at_start", value_parser = clap::value_parser!(u8).range(1..=i64::from(MAX_EVERY_DAYS)))]
    every_days: u8,
    /// Switch the start with a chat off again; the files stay
    #[arg(long, conflicts_with_all = ["hour", "budget_usd"])]
    at_start_off: bool,
    /// For a scheduler: the hour of the day it starts, 0 to 23
    #[arg(long, value_name = "HOUR", default_value_t = 3, value_parser = clap::value_parser!(u8).range(0..=23))]
    hour: u8,
    /// The most one run may cost, in US dollars, for example 3 or 2.50
    #[arg(long, value_name = "USD", default_value = "3", value_parser = budget)]
    budget_usd: String,
    /// Say what would be written; write nothing
    #[arg(long)]
    dry_run: bool,
    /// Machine-readable output
    #[arg(long)]
    json: bool,
}

/// An amount above zero with at most two decimals, as text: it is handed on,
/// never calculated with.
fn budget(s: &str) -> Result<String, String> {
    let (whole, cents) = s.split_once('.').unwrap_or((s, "0"));
    let digits = |p: &str, max: usize| {
        !p.is_empty() && p.len() <= max && p.bytes().all(|b| b.is_ascii_digit())
    };
    if digits(whole, 4) && digits(cents, 2) && s.bytes().any(|b| (b'1'..=b'9').contains(&b)) {
        Ok(s.to_string())
    } else {
        Err(
            "an amount above 0 and below 10000 with at most two decimals, for example 3 or 2.50"
                .into(),
        )
    }
}

/// The systems whose scheduler is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Windows,
    MacOs,
    Linux,
}

impl System {
    fn here() -> System {
        if cfg!(windows) {
            System::Windows
        } else if cfg!(target_os = "macos") {
            System::MacOs
        } else {
            System::Linux
        }
    }

    fn script_name(self) -> &'static str {
        match self {
            System::Windows => "run.ps1",
            System::MacOs | System::Linux => "run.sh",
        }
    }
}

/// `mcp.json`: this program with the unattended profile on the folder.
fn mcp_json(program: &str, data: &str) -> String {
    let v = json!({"mcpServers": {"europenny": {
        "command": program,
        "args": ["mcp", "serve", "--data", data, "--profile", "unattended"],
    }}});
    format!("{v:#}\n")
}

/// The options of the run, the same everywhere (docs/UNATTENDED.md), with
/// `mcp`, the settings file as the script writes it.
fn options(budget: &str, mcp: &str) -> String {
    format!(
        "--model sonnet --restricted --tools \"Read\" --allowedTools \"Read,mcp__europenny\" --strict-mcp-config --mcp-config {mcp} --max-budget-usd {budget} --no-session-persistence --output-format json"
    )
}

/// The run script. A pure function; plain ASCII, as Windows PowerShell reads
/// a file without a mark in the system's own code page.
/// `claude` is the folder it was found in: a scheduler starts with a short
/// PATH, without what nvm, volta, bun or npm add in a shell. `data` is the
/// data folder for a script that lies elsewhere; without it the script lies
/// in `_europenny/nightly/` and finds the folder from there.
fn run_script(system: System, budget: &str, claude: Option<&str>, data: Option<&str>) -> String {
    const IN_DATA: &str = "\"_europenny/nightly/mcp.json\"";
    match system {
        System::Windows => {
            let found = claude.map_or(String::new(), |d| format!(" + ';' + {}", ps_quote(d)));
            let (mcp, reports, folder) = match data {
                None => (
                    IN_DATA,
                    "Join-Path $PSScriptRoot 'reports'".to_string(),
                    "(Split-Path -Parent (Split-Path -Parent $PSScriptRoot))".to_string(),
                ),
                Some(d) => (
                    "(Join-Path $PSScriptRoot 'mcp.json')",
                    format!("Join-Path {} '_europenny\\nightly\\reports'", ps_quote(d)),
                    ps_quote(d),
                ),
            };
            let options = options(budget, mcp);
            let text = format!(
                r#"# europenny: the nightly run. Written by `europenny nightly`, yours to change.
# The report is written to reports\<time>.json, errors to reports\<time>.log.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
$OutputEncoding = $utf8
try {{ [Console]::OutputEncoding = $utf8 }} catch {{ }}
$env:{RUN_ENV} = '1'
$env:PATH = $env:PATH + ';' + (Join-Path $env:USERPROFILE '.local\bin'){found}
$reports = {reports}
[void][IO.Directory]::CreateDirectory($reports)
$name = Join-Path $reports (Get-Date -Format 'yyyy-MM-dd-HHmmss')
$prompt = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'prompt.md'), $utf8)
Set-Location -LiteralPath {folder}
if (-not (Get-Command claude -ErrorAction SilentlyContinue)) {{
    [IO.File]::WriteAllText("$name.log", 'claude was not found on the PATH of this run', $utf8)
    exit 127
}}
$ErrorActionPreference = 'Continue'
$said = @()
$errors = @()
$prompt | & claude -p {options} 2>&1 | ForEach-Object {{
    if ($_ -is [System.Management.Automation.ErrorRecord]) {{ $errors += "$_" }} else {{ $said += "$_" }}
}}
$code = $LASTEXITCODE
if ($said.Count) {{ [IO.File]::WriteAllText("$name.json", ($said -join "`n"), $utf8) }}
if ($errors.Count) {{ [IO.File]::WriteAllText("$name.log", ($errors -join "`n"), $utf8) }}
exit $code
"#
            );
            // Windows PowerShell reads UTF-8 only behind this mark.
            if text.is_ascii() {
                text
            } else {
                format!("\u{feff}{text}")
            }
        }
        System::MacOs | System::Linux => {
            let found = claude.map_or(String::new(), |d| format!(":{}", sh_quote(d)));
            let (mcp, go, prompt) = match data {
                None => (
                    IN_DATA,
                    r#"cd "$(dirname "$0")/../..""#.to_string(),
                    "_europenny/nightly/prompt.md",
                ),
                Some(d) => (
                    r#""$here/mcp.json""#,
                    format!(
                        "here=$(cd \"$(dirname \"$0\")\" && pwd) || exit 1\ncd {}",
                        sh_quote(d)
                    ),
                    r#""$here/prompt.md""#,
                ),
            };
            let options = options(budget, mcp);
            format!(
                r#"#!/bin/sh
# europenny: the nightly run. Written by `europenny nightly`, yours to change.
# The report is written to reports/<time>.json, errors to reports/<time>.log.
unset CDPATH
{go} || exit 1
{RUN_ENV}=1
export {RUN_ENV}
# A scheduler starts with a short PATH: the usual places of claude.
PATH="$PATH:$HOME/.local/bin:$HOME/.claude/local:/opt/homebrew/bin:/usr/local/bin"{found}
export PATH
mkdir -p _europenny/nightly/reports || exit 1
name="_europenny/nightly/reports/$(date +%Y-%m-%d-%H%M%S)"
if ! command -v claude >/dev/null 2>&1; then
    echo "claude was not found on the PATH of this run: $PATH" >"$name.log"
    exit 127
fi
claude -p {options} <{prompt} >"$name.tmp" 2>"$name.log"
code=$?
if [ -s "$name.tmp" ]; then mv "$name.tmp" "$name.json"; else rm -f "$name.tmp"; fi
[ -s "$name.log" ] || rm -f "$name.log"
exit $code
"#
            )
        }
    }
}

/// The folder `claude` is found in on the PATH given: absolute entries only.
fn claude_folder(system: System, path: &std::ffi::OsStr) -> Option<PathBuf> {
    let names: &[&str] = match system {
        System::Windows => &["claude.exe", "claude.cmd", "claude.ps1", "claude.bat"],
        System::MacOs | System::Linux => &["claude"],
    };
    std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .find(|d| names.iter().any(|n| d.join(n).is_file()))
}

/// What `mcp.json` gives the run.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Server {
    /// The unattended profile on this folder, served by this program.
    Right(String),
    /// The same on another folder, or on one that cannot be told.
    OtherFolder,
    /// No server europenny, a further one, a program that is not there, or
    /// not the unattended profile: nothing holds the run within its bounds.
    Unbound,
}

/// Whether the program `command` is there: by its path, or as a plain name on
/// the PATH given.
fn is_there(command: &str, path: &std::ffi::OsStr) -> bool {
    let c = Path::new(command);
    if c.components().count() == 1 && !c.is_absolute() {
        let names = [command.to_string(), format!("{command}.exe")];
        return std::env::split_paths(path)
            .filter(|d| d.is_absolute())
            .any(|d| names.iter().any(|n| d.join(n).is_file()));
    }
    c.is_absolute() && c.is_file()
}

/// Look at the text of an `mcp.json`; `data` is the data folder.
fn server_of(text: &str, data: &Path) -> Server {
    let v: Option<serde_json::Value> =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok();
    let args: Vec<&str> = v
        .as_ref()
        .and_then(|v| v.pointer("/mcpServers/europenny/args")?.as_array())
        .map(|a| a.iter().filter_map(serde_json::Value::as_str).collect())
        .unwrap_or_default();
    let after = |name: &str| {
        args.iter().enumerate().find_map(|(i, a)| {
            if *a == name {
                args.get(i + 1).copied()
            } else {
                a.strip_prefix(name)?.strip_prefix('=')
            }
        })
    };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let command = match server_command(text) {
        Ok(c) if is_there(&c, &path) && after("--profile") == Some("unattended") => c,
        _ => return Server::Unbound,
    };
    let same = after("--data").map(Path::new).is_some_and(|d| {
        d.is_absolute()
            && matches!((std::fs::canonicalize(d), std::fs::canonicalize(data)), (Ok(a), Ok(b)) if a == b)
    });
    if same {
        Server::Right(command)
    } else {
        Server::OtherFolder
    }
}

/// What `mcp.json` must hold, in words.
fn server_wanted(data: &str) -> String {
    format!(
        "one server only, named `europenny`, that starts a program that is there, with this data folder (--data {data}) and --profile unattended"
    )
}

/// `s` as one word for a POSIX shell.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `s` as a PowerShell string: it takes the curly single quotes for the
/// straight one, so each is doubled.
pub(crate) fn ps_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn xml_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `s` as one word of a systemd command line.
fn systemd_quote(s: &str) -> String {
    let s = s
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    format!("\"{s}\"")
}

/// The lines that switch the run on, try it once and switch it off.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Schedule {
    /// What starts it, in words.
    with: &'static str,
    on: String,
    try_once: String,
    off: String,
    note: &'static str,
}

/// The ways to have `script` (an absolute path) started every day at `hour`,
/// the recommended one first. A pure function.
fn schedules(system: System, script: &str, hour: u8) -> Vec<Schedule> {
    match system {
        System::Windows => {
            // The start is set again as local time: the cmdlet writes it in
            // UTC, which moves the run by an hour with summer time.
            let argument = ps_quote(&format!(
                "-NoProfile -NonInteractive -ExecutionPolicy Bypass -WindowStyle Hidden -File \"{script}\""
            ));
            vec![Schedule {
                with: "Windows Task Scheduler, in PowerShell",
                on: format!(
                    "$action = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument {argument}\n\
                     $trigger = New-ScheduledTaskTrigger -Daily -At '{hour:02}:00'\n\
                     $trigger.StartBoundary = (Get-Date '{hour:02}:00').ToString('s')\n\
                     $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 3)\n\
                     Register-ScheduledTask -TaskName 'europenny nightly' -Action $action -Trigger $trigger -Settings $settings"
                ),
                try_once: "Start-ScheduledTask -TaskName 'europenny nightly'".into(),
                off: "Unregister-ScheduledTask -TaskName 'europenny nightly' -Confirm:$false"
                    .into(),
                note: "It runs as you, without admin rights, in a hidden window, while you are signed in. When the computer was off at that hour, the run is made up later.",
            }]
        }
        System::MacOs => {
            let script = xml_text(script);
            vec![Schedule {
                with: "launchd, in a terminal",
                on: format!(
                    r#"mkdir -p ~/Library/LaunchAgents
cat >~/Library/LaunchAgents/com.europenny.nightly.plist <<'EUROPENNY'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>Label</key><string>com.europenny.nightly</string>
<key>ProgramArguments</key><array><string>/bin/sh</string><string>{script}</string></array>
<key>StartCalendarInterval</key><dict><key>Hour</key><integer>{hour}</integer><key>Minute</key><integer>0</integer></dict>
</dict></plist>
EUROPENNY
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/com.europenny.nightly.plist"#
                ),
                try_once: "launchctl kickstart gui/$(id -u)/com.europenny.nightly".into(),
                off: "launchctl bootout gui/$(id -u)/com.europenny.nightly\nrm ~/Library/LaunchAgents/com.europenny.nightly.plist".into(),
                note: "It runs while you are logged in. A run missed while the Mac slept is made up when it wakes; one missed while it was shut down is not.",
            }]
        }
        System::Linux => {
            let unit = systemd_quote(script);
            let command = format!("/bin/sh {}", sh_quote(script));
            // In a crontab a percent sign ends the command unless escaped.
            let line = format!(
                "0 {hour} * * * {} # europenny nightly",
                command.replace('%', r"\%")
            );
            vec![
                Schedule {
                    with: "a systemd user timer, in a terminal",
                    on: format!(
                        "mkdir -p ~/.config/systemd/user\n\
                         cat >~/.config/systemd/user/europenny-nightly.service <<'EUROPENNY'\n\
                         [Unit]\nDescription=europenny nightly run\n\n\
                         [Service]\nType=oneshot\nExecStart=/bin/sh {unit}\n\
                         EUROPENNY\n\
                         cat >~/.config/systemd/user/europenny-nightly.timer <<'EUROPENNY'\n\
                         [Unit]\nDescription=europenny nightly run\n\n\
                         [Timer]\nOnCalendar=*-*-* {hour:02}:00:00\nPersistent=true\n\n\
                         [Install]\nWantedBy=timers.target\n\
                         EUROPENNY\n\
                         systemctl --user daemon-reload\n\
                         systemctl --user enable --now europenny-nightly.timer"
                    ),
                    try_once: "systemctl --user start --no-block europenny-nightly.service".into(),
                    off: "systemctl --user disable --now europenny-nightly.timer\nrm ~/.config/systemd/user/europenny-nightly.service ~/.config/systemd/user/europenny-nightly.timer\nsystemctl --user daemon-reload".into(),
                    note: "It runs while you are logged in. When the computer was off at that hour, the run is made up later.",
                },
                Schedule {
                    with: "cron instead, where there is no systemd",
                    on: format!(
                        "(crontab -l 2>/dev/null; printf '%s\\n' {}) | crontab -",
                        sh_quote(&line)
                    ),
                    try_once: format!("env -i HOME=\"$HOME\" PATH=/usr/bin:/bin {command}"),
                    off: "crontab -l | grep -vF '# europenny nightly' | crontab -".into(),
                    note: "A run missed while the computer was off is not made up.",
                },
            ]
        }
    }
}

/// What became of one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum FileState {
    Written,
    WouldWrite,
    /// There with the same content.
    Same,
    /// There with other content: the person's, left as it is.
    Differs,
}

/// Whether `path` is missing (`None`), the same as `text` or another file. A
/// line end changed by an editor or by git makes no difference.
fn compare(path: &Path, text: &str) -> Result<Option<FileState>> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("{} cannot be read", shown(path))),
        Ok(m) if !m.is_file() => return Ok(Some(FileState::Differs)),
        Ok(_) => {}
    }
    let have = std::fs::read(path).with_context(|| format!("{} cannot be read", shown(path)))?;
    let same = String::from_utf8_lossy(&have).replace("\r\n", "\n") == text.replace("\r\n", "\n");
    Ok(Some(if same {
        FileState::Same
    } else {
        FileState::Differs
    }))
}

/// Write the files that are not there; one that is there stays as it is.
fn write_files(
    data: &Path,
    files: &[(&'static str, String)],
    dry_run: bool,
) -> Result<Vec<(&'static str, FileState)>> {
    let dir = data.join("_europenny").join(NIGHTLY_DIR);
    let mut out = Vec::new();
    if dry_run {
        for (name, text) in files {
            let is = compare(&dir.join(name), text)?;
            out.push((*name, is.unwrap_or(FileState::WouldWrite)));
        }
        return Ok(out);
    }
    let lock = JournalLock::acquire(data)?;
    europenny_intake::tool_subdir(data, &[NIGHTLY_DIR, REPORTS_DIR]).map_err(anyhow::Error::msg)?;
    for (name, text) in files {
        let is = match compare(&dir.join(name), text)? {
            Some(is) => is,
            None => {
                lock.replace_tool_file(&[NIGHTLY_DIR], name, text.as_bytes())?;
                FileState::Written
            }
        };
        out.push((*name, is));
    }
    if out.iter().any(|(_, w)| *w == FileState::Written) {
        let entry = JournalEntry::new("nightly_files", "ok")
            .path(format!("_europenny/{NIGHTLY_DIR}"), "")
            .detail("files of the nightly run written; nothing registered with the system");
        if let Some(w) = lock.note(&entry) {
            eprintln!("europenny nightly: {w}");
        }
    }
    Ok(out)
}

/// The same in the person's state folder (`dir`).
fn write_own(
    dir: &Path,
    files: &[(&'static str, String)],
    dry_run: bool,
) -> Result<Vec<(&'static str, FileState)>> {
    let cannot = |p: &Path| format!("{} cannot be written", shown(p));
    let mut out = Vec::new();
    for (name, text) in files {
        let path = dir.join(name);
        let is = match compare(&path, text)? {
            Some(is) => is,
            None if dry_run => FileState::WouldWrite,
            None => {
                std::fs::create_dir_all(dir).with_context(|| cannot(dir))?;
                let new = dir.join(format!("{name}.{}.new", std::process::id()));
                std::fs::write(&new, text)
                    .and_then(|()| std::fs::rename(&new, &path))
                    .with_context(|| cannot(&path))?;
                FileState::Written
            }
        };
        out.push((*name, is));
    }
    Ok(out)
}

/// A path as text for the files and lines: absolute, and without what no
/// quoting carries through a scheduler.
pub(crate) fn path_text(p: &Path, what: &str) -> Result<String> {
    let s = p
        .to_str()
        .with_context(|| format!("the path of {what} is not plain text"))?;
    if s.chars().any(char::is_control) {
        bail!("the path of {what} holds a control character");
    }
    // The long form of a Windows path is not taken by every program.
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) => match rest.strip_prefix(r"UNC\") {
            Some(share) => format!(r"\\{share}"),
            None => rest.to_string(),
        },
        None => s.to_string(),
    })
}

/// What was done and what to know about it, for both forms of the answer.
struct Answer {
    /// Where the files lie, in words.
    folder: String,
    files: Vec<(&'static str, FileState)>,
    /// Said under the files: what is the person's own, and what follows.
    notes: Vec<String>,
    /// The most a run costs, in words.
    limit: String,
    dry_run: bool,
}

/// Where a schedule that is there already would be seen.
fn look_for_schedule(system: System) -> &'static str {
    match system {
        System::Windows => "Task Scheduler, or `schtasks /query`",
        System::MacOs => "`launchctl list` and `crontab -l`",
        System::Linux => "`systemctl --user list-timers` and `crontab -l`",
    }
}

/// The notes on files that are the person's own. A pure function.
fn own_notes(
    system: System,
    files: &[(&'static str, FileState)],
    server: Server,
    data: &str,
    at_start: bool,
) -> Vec<String> {
    let differs = |n: &str| files.iter().any(|f| f.0 == n && f.1 == FileState::Differs);
    let mut out = Vec::new();
    if differs("mcp.json") {
        let mut s = format!(
            "The script uses the mcp.json that is there. It must name {}.",
            server_wanted(data)
        );
        s.push_str(&match server {
            Server::Right(program) => format!(
                " It does, and starts {}.",
                europenny_facts::one_line(&program)
            ),
            Server::OtherFolder => " It names another folder, or none that can be told.".into(),
            Server::Unbound => {
                " It does not, so nothing holds the run within its bounds: put that right first."
                    .into()
            }
        });
        out.push(s);
    }
    if !at_start && files.iter().any(|f| f.1 == FileState::Differs) {
        out.push(format!(
            "Somebody set this up before: look for a schedule that starts it already ({}) before you add another start.",
            look_for_schedule(system)
        ));
    }
    out
}

fn files_text(a: &Answer) -> String {
    let mut s = format!("The files of the run, in {}:\n", a.folder);
    for (name, w) in &a.files {
        let what = match w {
            FileState::Written => "written",
            FileState::WouldWrite => "would be written (dry run, nothing was)",
            FileState::Same => "there already, unchanged",
            FileState::Differs => {
                "there already and different: left as it is; to get the new one, move it away and run this again"
            }
        };
        s.push_str(&format!("  {name}: {what}\n"));
    }
    for n in &a.notes {
        s.push_str(&format!("{n}\n"));
    }
    s
}

/// The answer of `--at-start`. A pure function.
fn at_start_text(a: &Answer, days: u8) -> String {
    let on = if a.dry_run {
        "Dry run, nothing is switched on. It would be, for this folder on this computer"
    } else {
        "Switched on, for this folder on this computer"
    };
    format!(
        "{}\n{on}: when a chat starts and something waits to be read, chats or files that are new or changed, a run catches up in the background, at most {}. New files alone start one too. europenny itself calls no model; it starts your own script, a session of your own Claude Code, so it uses your Claude plan or your API key, {}. Its reports go to _europenny/nightly/reports/, and `europenny setup` says how the last one went.\nThe switch and these files are kept in your own settings folder, not in the data folder: a copy of the data folder starts nothing elsewhere, and nothing in it is run. A chat whose Claude is signed in elsewhere or uses another address than this one starts nothing.\nSwitch it off: the same command with --at-start-off.\n",
        files_text(a),
        every(days),
        a.limit,
    )
}

const CHANGE_HOUR: &str = "To change the hour, switch it off first, then on with the new lines.";
const KEY_NOTE: &str = "An API key set only in your shell's profile is not seen by a scheduler.";

fn schedule_text(a: &Answer, schedules: &[Schedule], hour: u8) -> String {
    let mut s = files_text(a);
    s.push_str(&format!(
        "\nNothing is switched on by this. Simplest: run it again with --at-start, and it catches up in the background when a chat starts and chats, or new or changed files, wait to be read, at most {}.\n\nFor a computer that is on at night, the lines below start it every day at {hour:02}:00 instead; europenny registers nothing with the system. It is a session of your own Claude Code, so it uses your Claude plan or your API key, {}. Its reports go to _europenny/nightly/reports/. {KEY_NOTE}\n",
        every(EVERY_DAYS), a.limit
    ));
    for c in schedules {
        s.push_str(&format!("\nWith {}. {} {CHANGE_HOUR}\n", c.with, c.note));
        for (title, lines) in [
            ("Switch it on", &c.on),
            ("Try it once now", &c.try_once),
            ("Switch it off", &c.off),
        ] {
            s.push_str(&format!("\n{title}:\n{lines}\n"));
        }
    }
    s
}

/// The person's state folder, or why there is none.
fn state() -> Result<PathBuf> {
    crate::cmd_session::outside().state.with_context(|| {
        format!(
            "your own folder for settings on this computer is not known; name one in {STATE_ENV} (an absolute path). A development build always needs it"
        )
    })
}

fn off(c: &Cli, data: &Path) -> Result<i32> {
    let state = state()?;
    let was = if c.dry_run {
        europenny_sessions::read_switch(&state, data)?.is_some_and(|s| s.on)
    } else {
        switch_off(&state, data, &now_text())?
    };
    if c.json {
        println!(
            "{:#}",
            json!({"at_start": {"on": was && c.dry_run, "was_on": was}, "dry_run": c.dry_run})
        );
    } else {
        println!(
            "{}",
            match (was, c.dry_run) {
                (true, false) => {
                    "Switched off: no chat starts a run any more. One that is running ends by itself. The files stay; a scheduler you set up is not touched."
                }
                (true, true) => "Dry run: it is on, and would be switched off.",
                (false, _) => "It was not switched on for this folder on this computer.",
            }
        );
    }
    Ok(0)
}

fn exec(c: &Cli) -> Result<i32> {
    if in_reading_run() {
        bail!(
            "refused: {RUN_ENV} is set, which marks a run without the person; nothing was written"
        );
    }
    if !c.data.is_dir() {
        bail!("the data folder {} does not exist", shown(&c.data));
    }
    let data = std::path::absolute(&c.data).context("the data folder has no absolute path")?;
    if c.at_start_off {
        return off(c, &data);
    }
    let program = std::env::current_exe().context("this program's own path cannot be told")?;
    let data_text = path_text(&data, "the data folder")?;
    let program = path_text(&program, "this program")?;
    let system = System::here();
    // Before anything is written.
    let state = if c.at_start { Some(state()?) } else { None };
    let dir = match &state {
        Some(s) => run_folder(s, &data)?,
        None => data.join("_europenny").join(NIGHTLY_DIR),
    };
    let ours = mcp_json(&program, &data_text);
    let server = match std::fs::read(dir.join("mcp.json")) {
        Ok(b) => server_of(&String::from_utf8_lossy(&b), &data),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Server::Right(program.clone()),
        Err(e) => {
            return Err(e)
                .with_context(|| format!("the mcp.json in {} cannot be read", shown(&dir)));
        }
    };
    if c.at_start && server == Server::Unbound {
        bail!(
            "refused: the mcp.json in {} is not europenny's, and nothing in it would hold a run without you within its bounds. It must name {}. Put it right, or move it away and run this again. Nothing was written or switched on",
            shown(&dir),
            server_wanted(&data_text)
        );
    }
    let claude = std::env::var_os("PATH")
        .and_then(|p| claude_folder(system, &p))
        .and_then(|d| path_text(&d, "the folder of claude").ok());
    let files = [
        ("prompt.md", PROMPT.replace("\r\n", "\n")),
        ("mcp.json", ours),
        (
            system.script_name(),
            run_script(
                system,
                &c.budget_usd,
                claude.as_deref(),
                state.as_ref().map(|_| data_text.as_str()),
            ),
        ),
    ];
    if !c.dry_run {
        crate::set_up(&data)?;
    }
    let written = if state.is_some() {
        write_own(&dir, &files, c.dry_run)?
    } else {
        write_files(&data, &files, c.dry_run)?
    };
    let mut notes = own_notes(system, &written, server, &data_text, c.at_start);
    if claude.is_none() {
        notes.push("claude is not on the PATH here; the script looks in the usual places, and says in its report folder when it does not find it.".into());
    }
    let own = |(n, w): &(&str, FileState)| n.starts_with("run.") && *w == FileState::Differs;
    let limit = if written.iter().any(own) {
        "up to the limit your own script sets".to_string()
    } else {
        format!("at most {} US dollars a run", c.budget_usd)
    };
    let answer = Answer {
        folder: if state.is_some() {
            shown(&dir)
        } else {
            format!("_europenny/{NIGHTLY_DIR}/")
        },
        files: written,
        notes,
        limit,
        dry_run: c.dry_run,
    };
    let mut v = json!({
        "files": answer.files.iter().map(|(n, w)| (n.to_string(), json!(w))).collect::<serde_json::Map<_, _>>(),
        "notes": answer.notes, "registered": false, "budget_usd": c.budget_usd,
        "uses": "the person's Claude plan or API key", "dry_run": c.dry_run});
    let text = if let Some(state) = state {
        if !c.dry_run {
            switch_on(
                &state,
                &data,
                c.every_days,
                &now_text(),
                &crate::background::sign_in(),
            )?;
        }
        v["at_start"] =
            json!({"on": !c.dry_run, "every_days": c.every_days, "kept_in": shown(&dir)});
        at_start_text(&answer, c.every_days)
    } else {
        let script = Path::new(&data_text)
            .join("_europenny")
            .join(NIGHTLY_DIR)
            .join(system.script_name());
        // One kind of separator: some programs take a mixed path badly.
        let script = path_text(&script.components().collect::<PathBuf>(), "the run script")?;
        let schedules = schedules(system, &script, c.hour);
        v["hour"] = json!(c.hour);
        v["schedules"] = json!(schedules);
        v["change_hour"] = json!(CHANGE_HOUR);
        schedule_text(&answer, &schedules, c.hour)
    };
    if c.json {
        println!("{v:#}");
    } else {
        print!("{text}");
    }
    Ok(0)
}

/// Whether `europenny nightly <args>` is a command line this binary takes.
#[cfg(test)]
pub(crate) fn parses(args: &[String]) -> Result<(), String> {
    let argv = std::iter::once("europenny nightly".to_string()).chain(args.iter().cloned());
    Cli::try_parse_from(argv)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `europenny nightly --data <folder>`.
pub fn run(args: &[String]) -> i32 {
    let argv = std::iter::once("europenny nightly".to_string()).chain(args.iter().cloned());
    match Cli::try_parse_from(argv) {
        Ok(c) => match exec(&c) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("europenny nightly: {e:#}");
                1
            }
        },
        Err(e) => {
            let _ = e.print();
            if e.use_stderr() { 2 } else { 0 }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [System; 3] = [System::Windows, System::MacOs, System::Linux];

    #[test]
    fn a_budget_is_an_amount() {
        for ok in ["3", "0.5", "2.50", "100"] {
            assert_eq!(budget(ok).as_deref(), Ok(ok));
        }
        for bad in [
            "", "0", "0.00", "-1", "3.", ".5", "1.234", "3; rm", "1e3", "12345",
        ] {
            assert!(budget(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_run_script_is_the_command_of_the_docs() {
        let docs = include_str!("../../../docs/UNATTENDED.md");
        let line = docs
            .lines()
            .find(|l| l.starts_with("claude -p \"<prompt>\""))
            .unwrap();
        let want = line
            .replace("\"<prompt>\" ", "")
            .replace("<file>", "\"_europenny/nightly/mcp.json\"")
            .replace("<n>", "2.50");
        for system in ALL {
            let s = run_script(system, "2.50", None, None);
            assert!(s.contains(&want), "{want}\n{s}");
            assert!(s.contains("EUROPENNY_SESSION_RUN") && s.is_ascii());
            assert!(s.contains("prompt.md") && s.contains("reports"));
            // It holds no path of its own, and git has no part in it.
            assert!(!s.contains("git") && !s.contains("--data"), "{s}");
        }
    }

    #[test]
    fn mcp_json_carries_any_path() {
        let (program, data) = (
            r"C:\Prog & Co\euro penny.exe",
            "/home/zo\u{eb} \"x\"/Papi'ere",
        );
        let v: serde_json::Value = serde_json::from_str(&mcp_json(program, data)).unwrap();
        let s = &v["mcpServers"]["europenny"];
        assert_eq!(s["command"], program);
        assert_eq!(
            s["args"],
            json!(["mcp", "serve", "--data", data, "--profile", "unattended"])
        );
    }

    #[test]
    fn windows_lines_carry_spaces_quotes_and_umlauts() {
        let script = "C:\\J\u{f6}rg's \u{2019}Akten\\_europenny\\nightly\\run.ps1";
        let s = schedules(System::Windows, script, 3).remove(0);
        assert!(s.on.contains(
            "-WindowStyle Hidden -File \"C:\\J\u{f6}rg''s \u{2019}\u{2019}Akten\\_europenny\\nightly\\run.ps1\"'"
        ), "{}", s.on);
        for want in [
            "-Daily -At '03:00'",
            "$trigger.StartBoundary = (Get-Date '03:00').ToString('s')",
            "-StartWhenAvailable",
            "-TaskName 'europenny nightly'",
        ] {
            assert!(s.on.contains(want), "{want}");
        }
        assert!(!s.on.contains("RunLevel") && !s.on.contains("-User"));
        assert!(s.off.starts_with("Unregister-ScheduledTask"));
        assert!(s.try_once.starts_with("Start-ScheduledTask"));
    }

    #[test]
    fn macos_lines_carry_spaces_quotes_and_umlauts() {
        let s = schedules(System::MacOs, "/Users/j\u{f6}rg/A & B's \"x\"/run.sh", 0).remove(0);
        assert!(
            s.on.contains("<string>/Users/j\u{f6}rg/A &amp; B's \"x\"/run.sh</string>"),
            "{}",
            s.on
        );
        assert!(s.on.contains("<integer>0</integer><key>Minute</key>"));
        assert!(s.on.contains("<<'EUROPENNY'") && s.on.contains("launchctl bootstrap gui/"));
        assert!(s.off.contains("bootout") && s.try_once.contains("kickstart"));
    }

    #[test]
    fn linux_lines_carry_spaces_quotes_and_umlauts() {
        let l = schedules(System::Linux, "/home/j\u{f6}rg/A's \"b\" 5% $x/run.sh", 4);
        let (timer, cron) = (&l[0], &l[1]);
        assert!(
            timer
                .on
                .contains("\nExecStart=/bin/sh \"/home/j\u{f6}rg/A's \\\"b\\\" 5%% $$x/run.sh\"\n"),
            "{}",
            timer.on
        );
        assert!(
            timer
                .on
                .contains("\nOnCalendar=*-*-* 04:00:00\nPersistent=true\n")
        );
        // The shell takes the quoting of the whole line off, cron the one of
        // the percent sign.
        let line =
            "0 4 * * * /bin/sh '/home/j\u{f6}rg/A'\\''s \"b\" 5\\% $x/run.sh' # europenny nightly";
        assert!(cron.on.contains(&sh_quote(line)), "{}", cron.on);
        assert!(cron.off.contains("grep -vF '# europenny nightly'"));
        assert!(cron.try_once.starts_with("env -i HOME="));
        assert_eq!(sh_quote("a'b"), r"'a'\''b'");
    }

    #[test]
    fn a_file_that_is_there_and_differs_is_left() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("J\u{f6}rg's papers");
        europenny_sessions::ensure_data_dir(&data).unwrap();
        let dir = data.join("_europenny/nightly");
        let files = [
            ("prompt.md", "p\n".to_string()),
            ("run.sh", "r\n".to_string()),
        ];
        let dry = write_files(&data, &files, true).unwrap();
        assert!(dry.iter().all(|(_, w)| *w == FileState::WouldWrite) && !dir.exists());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("run.sh"), "mine").unwrap();
        std::fs::write(dir.join("prompt.md"), "p\r\n").unwrap();
        let done = write_files(&data, &files, false).unwrap();
        assert_eq!(
            done,
            [
                ("prompt.md", FileState::Same),
                ("run.sh", FileState::Differs)
            ]
        );
        assert_eq!(std::fs::read(dir.join("run.sh")).unwrap(), b"mine");
        std::fs::remove_file(dir.join("run.sh")).unwrap();
        let done = write_files(&data, &files, false).unwrap();
        assert_eq!(done[1].1, FileState::Written);
        assert!(dir.join("reports").is_dir());
        let answer = Answer {
            folder: "_europenny/nightly/".into(),
            files: done,
            notes: vec!["a note".into()],
            limit: "at most 3 US dollars a run".into(),
            dry_run: false,
        };
        let text = schedule_text(&answer, &schedules(System::Linux, "/x/run.sh", 3), 3);
        for want in [
            "Claude plan or your API key",
            "Switch it off",
            "registers nothing",
            "cron",
            "a note",
            "To change the hour, switch it off first",
            "API key set only in your shell's profile",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(text.find("--at-start").unwrap() < text.find("Switch it on").unwrap());
        let on = at_start_text(&answer, 3);
        for want in [
            "at most every 3 days",
            "chats or files that are new or changed",
            "New files alone start one too",
            "calls no model",
            "nothing in it is run",
            "--at-start-off",
        ] {
            assert!(on.contains(want), "{want}: {on}");
        }
        assert!(!on.contains("nightly run"));
        assert!(!(text + &on).contains(['\u{2013}', '\u{2014}']));
        assert!(path_text(Path::new("/a\nb"), "x").is_err());
        for (long, short) in [
            (r"\\?\C:\a", r"C:\a"),
            (r"\\?\UNC\server\share\a", r"\\server\share\a"),
            ("/a", "/a"),
        ] {
            assert_eq!(path_text(Path::new(long), "x").unwrap(), short);
        }
    }

    /// A scheduler's PATH does not hold what nvm, volta, bun or npm add.
    #[test]
    fn the_script_knows_where_claude_was_found() {
        let tmp = tempfile::tempdir().unwrap();
        let (none, dir) = (tmp.path().join("none"), tmp.path().join("J\u{f6}rg's bin"));
        for d in [&none, &dir] {
            std::fs::create_dir(d).unwrap();
        }
        let path = std::env::join_paths([Path::new("bin"), &none, &dir]).unwrap();
        for (system, name) in [(System::Windows, "claude.cmd"), (System::MacOs, "claude")] {
            assert_eq!(claude_folder(system, &path), None, "{system:?}");
            std::fs::write(dir.join(name), "x").unwrap();
            assert_eq!(claude_folder(system, &path).as_ref(), Some(&dir));
        }
        let s = run_script(System::Windows, "3", Some("C:\\J\u{f6}rg's bin"), None);
        assert!(s.starts_with("\u{feff}#"));
        assert!(s.contains("+ ';' + 'C:\\J\u{f6}rg''s bin'\n"), "{s}");
        let s = run_script(System::Linux, "3", Some("/home/j\u{f6}rg's/bin"), None);
        assert!(s.starts_with("#!/bin/sh"));
        assert!(
            s.contains(":/usr/local/bin\":'/home/j\u{f6}rg'\\''s/bin'\n"),
            "{s}"
        );
    }

    #[test]
    fn an_mcp_json_of_somebodys_own_is_looked_at() {
        let tmp = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let program = std::env::current_exe().unwrap();
        let program = program.to_str().unwrap();
        let text = |d: &Path| mcp_json(program, d.to_str().unwrap());
        let own = text(tmp.path());
        assert_eq!(server_of(&own, tmp.path()), Server::Right(program.into()));
        let mut joined: serde_json::Value = serde_json::from_str(&own).unwrap();
        joined["mcpServers"]["europenny"]["args"] = json!(["--profile=unattended"]);
        assert_eq!(
            server_of(&joined.to_string(), tmp.path()),
            Server::OtherFolder
        );
        assert_eq!(
            server_of(&text(other.path()), tmp.path()),
            Server::OtherFolder
        );
        let mut further: serde_json::Value = serde_json::from_str(&own).unwrap();
        further["mcpServers"]["b"] = json!({"command": program});
        let gone = tmp.path().join("gone.exe");
        for bad in [
            "",
            "{}",
            &own.replace("unattended", "full"),
            &own.replace("\"europenny\": {", "\"notes\": {"),
            &further.to_string(),
            &mcp_json(gone.to_str().unwrap(), tmp.path().to_str().unwrap()),
        ] {
            assert_eq!(server_of(bad, tmp.path()), Server::Unbound, "{bad}");
        }
        // A plain name is looked up on the PATH.
        std::fs::write(tmp.path().join("penny"), "x").unwrap();
        assert!(is_there("penny", tmp.path().as_os_str()));
        assert!(!is_there("penny", other.path().as_os_str()));
        assert!(!is_there("./penny", tmp.path().as_os_str()));
        let mine = [
            ("mcp.json", FileState::Differs),
            ("run.sh", FileState::Same),
        ];
        let n = own_notes(System::Linux, &mine, Server::Unbound, "/d", false).join("\n");
        for want in [
            "`europenny`",
            "--data /d",
            "--profile unattended",
            "It does not",
            "crontab -l",
        ] {
            assert!(n.contains(want), "{want}: {n}");
        }
        let right = || Server::Right("/bin/penny".into());
        let n = own_notes(System::Linux, &mine, right(), "/d", true);
        assert!(n.len() == 1 && n[0].contains("starts /bin/penny"), "{n:?}");
        let script = [
            ("mcp.json", FileState::Same),
            ("run.ps1", FileState::Differs),
        ];
        let n = own_notes(System::Windows, &script, right(), "/d", false);
        assert!(n.len() == 1 && n[0].contains("schtasks"));
        let same = [("run.sh", FileState::Same)];
        assert!(own_notes(System::Linux, &same, right(), "/d", false).is_empty());
    }

    /// A script outside the data folder names that folder, quoted, and finds
    /// its own files beside itself.
    #[test]
    fn the_script_in_the_state_folder_names_the_data_folder() {
        let s = run_script(
            System::Windows,
            "3",
            None,
            Some("C:\\J\u{f6}rg's \u{2019}Akten"),
        );
        for want in [
            "Set-Location -LiteralPath 'C:\\J\u{f6}rg''s \u{2019}\u{2019}Akten'\n",
            "--mcp-config (Join-Path $PSScriptRoot 'mcp.json') ",
            "(Join-Path $PSScriptRoot 'prompt.md')",
            "$reports = Join-Path 'C:\\J\u{f6}rg''s \u{2019}\u{2019}Akten' '_europenny\\nightly\\reports'\n",
        ] {
            assert!(s.contains(want), "{want}: {s}");
        }
        let s = run_script(System::Linux, "3", None, Some("/home/j\u{f6}rg's/$x"));
        for want in [
            "\ncd '/home/j\u{f6}rg'\\''s/$x' || exit 1\n",
            "--mcp-config \"$here/mcp.json\" ",
            " <\"$here/prompt.md\" ",
        ] {
            assert!(s.contains(want), "{want}: {s}");
        }
        assert!(!s.contains("nightly/mcp.json") && !s.contains("nightly/prompt.md"));
    }
}
