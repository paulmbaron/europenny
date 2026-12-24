//! `europenny nightly`: the files of the nightly run, in
//! `_europenny/nightly/`, and the lines that switch it on, try it and switch
//! it off. It registers nothing with the system: the person, or a chat on
//! their word, runs the lines it prints.
//!
//! The run script holds no path (it starts from its own folder), so only
//! `mcp.json` and the printed lines carry one, each quoted by the rules of
//! what reads it. The texts for every system are pure functions, tested on
//! all of them.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Parser;
use europenny_intake::{JournalEntry, JournalLock, shown};
use europenny_sessions::{NIGHTLY_DIR, REPORTS_DIR, RUN_ENV, in_reading_run};
use serde::Serialize;
use serde_json::json;

/// The prompt of the run.
const PROMPT: &str = include_str!("../../../docs/NIGHTLY-PROMPT.md");

#[derive(Parser, Debug)]
#[command(
    name = "europenny nightly",
    about = "Write the files of the nightly run into _europenny/nightly/ and print the lines that switch it on, try it once and switch it off; nothing is registered with the system"
)]
struct Cli {
    /// The data folder
    #[arg(long)]
    data: PathBuf,
    /// The hour of the day it starts, 0 to 23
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

/// The options of the run, the same everywhere (docs/UNATTENDED.md). The
/// settings file is named from the data folder, where the run starts.
fn options(budget: &str) -> String {
    format!(
        "--model sonnet --restricted --tools \"Read\" --allowedTools \"Read,mcp__europenny\" --strict-mcp-config --mcp-config \"_europenny/nightly/mcp.json\" --max-budget-usd {budget} --no-session-persistence --output-format json"
    )
}

/// The run script. A pure function; plain ASCII, as Windows PowerShell reads
/// a file without a mark in the system's own code page.
fn run_script(system: System, budget: &str) -> String {
    let options = options(budget);
    match system {
        System::Windows => format!(
            r#"# europenny: the nightly run. Written by `europenny nightly`, yours to change.
# The report is written to reports\<time>.json, errors to reports\<time>.log.
$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
$OutputEncoding = $utf8
try {{ [Console]::OutputEncoding = $utf8 }} catch {{ }}
$env:{RUN_ENV} = '1'
$env:PATH = $env:PATH + ';' + (Join-Path $env:USERPROFILE '.local\bin')
$reports = Join-Path $PSScriptRoot 'reports'
[void][IO.Directory]::CreateDirectory($reports)
$name = Join-Path $reports (Get-Date -Format 'yyyy-MM-dd-HHmmss')
$prompt = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'prompt.md'), $utf8)
Set-Location -LiteralPath (Split-Path -Parent (Split-Path -Parent $PSScriptRoot))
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
        ),
        System::MacOs | System::Linux => format!(
            r#"#!/bin/sh
# europenny: the nightly run. Written by `europenny nightly`, yours to change.
# The report is written to reports/<time>.json, errors to reports/<time>.log.
unset CDPATH
cd "$(dirname "$0")/../.." || exit 1
{RUN_ENV}=1
export {RUN_ENV}
# A scheduler starts with a short PATH: the usual places of claude.
PATH="$PATH:$HOME/.local/bin:$HOME/.claude/local:/opt/homebrew/bin:/usr/local/bin"
export PATH
mkdir -p _europenny/nightly/reports || exit 1
name="_europenny/nightly/reports/$(date +%Y-%m-%d-%H%M%S)"
if ! command -v claude >/dev/null 2>&1; then
    echo "claude was not found on the PATH of this run: $PATH" >"$name.log"
    exit 127
fi
claude -p {options} <_europenny/nightly/prompt.md >"$name.tmp" 2>"$name.log"
code=$?
if [ -s "$name.tmp" ]; then mv "$name.tmp" "$name.json"; else rm -f "$name.tmp"; fi
[ -s "$name.log" ] || rm -f "$name.log"
exit $code
"#
        ),
    }
}

/// `s` as one word for a POSIX shell.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `s` as a PowerShell string: it takes the curly single quotes for the
/// straight one, so each is doubled.
fn ps_quote(s: &str) -> String {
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

/// A path as text for the files and lines: absolute, and without what no
/// quoting carries through a scheduler.
fn path_text(p: &Path, what: &str) -> Result<String> {
    let s = p
        .to_str()
        .with_context(|| format!("the path of {what} is not plain text"))?;
    if s.chars().any(char::is_control) {
        bail!("the path of {what} holds a control character");
    }
    // The long form of a Windows path is not taken by every program.
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => rest.to_string(),
        _ => s.to_string(),
    })
}

fn report_text(
    files: &[(&'static str, FileState)],
    schedules: &[Schedule],
    hour: u8,
    budget: &str,
) -> String {
    let mut s = String::from("The nightly run, in _europenny/nightly/:\n");
    for (name, w) in files {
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
    let own = |(n, w): &(&str, FileState)| n.starts_with("run.") && *w == FileState::Differs;
    let limit = if files.iter().any(own) {
        "up to the limit your own script sets".to_string()
    } else {
        format!("at most {budget} US dollars a run")
    };
    s.push_str(&format!(
        "\nNothing is switched on by this: europenny registers nothing with the system. The lines below start the run every day at {hour:02}:00. It is a session of your own Claude Code, so it uses your Claude plan or your API key, {limit}. Its reports go to _europenny/nightly/reports/.\n"
    ));
    for c in schedules {
        s.push_str(&format!("\nWith {}. {}\n", c.with, c.note));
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
    let program = std::env::current_exe().context("this program's own path cannot be told")?;
    let data_text = path_text(&data, "the data folder")?;
    let program = path_text(&program, "this program")?;
    let system = System::here();
    let files = [
        ("prompt.md", PROMPT.replace("\r\n", "\n")),
        ("mcp.json", mcp_json(&program, &data_text)),
        (system.script_name(), run_script(system, &c.budget_usd)),
    ];
    if !c.dry_run {
        crate::set_up(&data)?;
    }
    let written = write_files(&data, &files, c.dry_run)?;
    let script = Path::new(&data_text)
        .join("_europenny")
        .join(NIGHTLY_DIR)
        .join(system.script_name());
    // One kind of separator: some programs take a mixed path badly.
    let script = path_text(&script.components().collect::<PathBuf>(), "the run script")?;
    let schedules = schedules(system, &script, c.hour);
    if c.json {
        let files: serde_json::Map<String, serde_json::Value> = written
            .iter()
            .map(|(n, w)| (n.to_string(), json!(w)))
            .collect();
        let v = json!({"files": files, "registered": false, "hour": c.hour,
            "budget_usd": c.budget_usd, "uses": "the person's Claude plan or API key",
            "schedules": schedules});
        println!("{v:#}");
    } else {
        print!(
            "{}",
            report_text(&written, &schedules, c.hour, &c.budget_usd)
        );
    }
    Ok(0)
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
            let s = run_script(system, "2.50");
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
        let text = report_text(&done, &schedules(System::Linux, "/x/run.sh", 3), 3, "3");
        for want in [
            "Claude plan or your API key",
            "Switch it off",
            "registers nothing",
            "cron",
        ] {
            assert!(text.contains(want), "{want}: {text}");
        }
        assert!(!text.contains(['\u{2013}', '\u{2014}']));
        assert!(path_text(Path::new("/a\nb"), "x").is_err());
    }
}
