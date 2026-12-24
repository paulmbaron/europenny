//! Starting the person's own run script when a chat starts, beside
//! everything else: it outlives the hook and the chat, shows no window and
//! holds none of their pipes. europenny itself calls no model here; what is
//! started is the script in their state folder, switched on with
//! `europenny nightly --at-start`. Whether it is due is decided in
//! `europenny_sessions::claim`.

use std::io::{IsTerminal as _, Read as _};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use europenny_sessions::{
    MAX_HOOK_INPUT, Outside, RUN_ENV, SignIn, chat_started, claim, now_text, session_variable,
    start_failed, started_by_program,
};

/// How long the hook's input is waited for.
const INPUT_WAIT: Duration = Duration::from_secs(2);
/// How long the short-lived starter is waited for.
const START_WAIT: Duration = Duration::from_secs(20);

/// The session the hook that called this program reports as started. `None`
/// for a chat that ends and for a person's own call: the start and the end
/// hook run the same command line, and only its input tells them apart.
pub(crate) fn hook_start() -> Option<String> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    // On its own thread: whoever leaves the pipe open does not hold this up.
    std::thread::Builder::new()
        .name("hook-input".into())
        .spawn(move || {
            let mut input = Vec::new();
            let stdin = std::io::stdin();
            if stdin
                .lock()
                .take(MAX_HOOK_INPUT as u64)
                .read_to_end(&mut input)
                .is_ok()
            {
                let _ = tx.send(input);
            }
        })
        .ok()?;
    chat_started(&rx.recv_timeout(INPUT_WAIT).ok()?)
}

/// Where the person's Claude is signed in, by this process's environment.
pub(crate) fn sign_in() -> SignIn {
    SignIn::from_vars(std::env::vars_os())
}

/// Start the run if one is due, after the sweep of a chat that starts.
/// `starting` is that chat, when it is known. Says nothing: the status
/// (`europenny setup`) tells how it went.
pub(crate) fn start_if_due(data: &Path, outside: &Outside, starting: Option<&str>) {
    let Some(state) = &outside.state else { return };
    if started_by_program(|k| std::env::var_os(k)) {
        return;
    }
    let Ok(Ok(c)) = claim(state, data, starting, &now_text(), &sign_in()) else {
        return;
    };
    if let Err(why) = start(&c.script) {
        let _ = start_failed(state, data, &why);
    }
}

/// Start `script` through a starter that ends at once: the run belongs to no
/// process of the chat, and on Windows the way through the shell is the one
/// that hands on no open pipe.
fn start(script: &Path) -> Result<(), String> {
    let script =
        crate::cmd_nightly::path_text(script, "the run script").map_err(|e| e.to_string())?;
    let mut c = starter(&script);
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Also for a script somebody wrote: the run's own chat is not queued.
        .env(RUN_ENV, "1")
        // The run works in the data folder; Windows' command shell, which
        // some installs of claude go through, must take no program from there.
        .env("NoDefaultCurrentDirectoryInExePath", "1");
    for (name, _) in std::env::vars_os() {
        if session_variable(&name.to_string_lossy()) {
            c.env_remove(name);
        }
    }
    let mut child = spawn(&mut c).map_err(|e| format!("the run could not be started ({e})"))?;
    let begun = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(()),
            Ok(Some(s)) => return Err(format!("the run could not be started ({s})")),
            Ok(None) if begun.elapsed() < START_WAIT => {
                std::thread::sleep(Duration::from_millis(50));
            }
            // It may still get there; the next interval shows.
            Ok(None) => return Ok(()),
            Err(e) => return Err(format!("the run could not be started ({e})")),
        }
    }
}

/// What `Start-Process` is told. A pure function.
#[cfg(any(windows, test))]
fn start_line(script: &str) -> String {
    let args = crate::cmd_nightly::ps_quote(&format!(
        "-NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{script}\""
    ));
    format!(
        "$ErrorActionPreference = 'Stop'; Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -WindowStyle Hidden -ArgumentList {args}"
    )
}

#[cfg(windows)]
fn starter(script: &str) -> Command {
    let mut c = Command::new("powershell.exe");
    c.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(start_line(script))
        // Set by a newer PowerShell above, it hides this one's own commands.
        .env_remove("PSModulePath");
    c
}

#[cfg(windows)]
fn spawn(c: &mut Command) -> std::io::Result<Child> {
    use std::os::windows::process::CommandExt as _;
    const NO_WINDOW: u32 = 0x0800_0000;
    const OUT_OF_THE_JOB: u32 = 0x0100_0000;
    // Out of a job that ends with the chat, where the job allows it.
    c.creation_flags(NO_WINDOW | OUT_OF_THE_JOB)
        .spawn()
        .or_else(|_| c.creation_flags(NO_WINDOW).spawn())
}

#[cfg(not(windows))]
fn starter(script: &str) -> Command {
    let mut c = Command::new("/bin/sh");
    // Closing the terminal must not end it.
    c.args(["-c", "trap '' HUP; /bin/sh \"$0\" &"]).arg(script);
    c
}

#[cfg(not(windows))]
fn spawn(c: &mut Command) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt as _;
    c.process_group(0).spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_quoted_for_the_starter() {
        let l = start_line(r"C:\J\u{f6}rg's papers\run.ps1");
        assert!(
            l.contains("-File \"C:\\J\\u{f6}rg''s papers\\run.ps1\"'"),
            "{l}"
        );
        assert!(l.contains("-WindowStyle Hidden"));
    }
}
