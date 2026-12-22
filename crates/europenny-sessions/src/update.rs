//! The hint that a newer version is there. europenny never looks on the
//! network: the plugin, which Claude Code updates, names its own version to
//! the program, and an older program says so once per version and data
//! folder, and once more two weeks later.

use std::io::Write as _;
use std::path::Path;
use std::time::SystemTime;

use crate::queue::{SESSIONS_DIR, read_own_file};

/// The start of the name of the file in `_europenny/sessions/` that says
/// when the person was told of a version; the version follows.
pub const UPDATE_TOLD_PREFIX: &str = "update-told-";
/// The same for the one reminder.
pub const UPDATE_REMINDED_PREFIX: &str = "update-reminded-";
/// The reminder comes this many days after the first time.
const REMIND_AFTER_DAYS: i64 = 14;

/// A version as three numbers; `None` for anything else.
fn numbers(v: &str) -> Option<[u64; 3]> {
    let parts: Vec<u64> = v
        .split('.')
        .map(|p| {
            let digits = p.bytes().all(|b| b.is_ascii_digit());
            digits.then(|| p.parse().ok()).flatten()
        })
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// The plugin's version, written anew from its numbers, when it is newer
/// than the program's. A version that is not three numbers is never newer.
/// A pure decision.
pub fn newer_plugin(plugin: &str, program: &str) -> Option<String> {
    let (p, own) = (numbers(plugin)?, numbers(program)?);
    (p > own).then(|| format!("{}.{}.{}", p[0], p[1], p[2]))
}

/// True when the person was told at `told` (the file's text, or when that is
/// no time the time the file was `written`) long enough before `now` to be
/// reminded; never when there is no time. A pure decision.
fn reminder_due(told: &str, written: Option<SystemTime>, now: &str) -> bool {
    let time = |t: &str| {
        chrono::DateTime::parse_from_rfc3339(t.trim())
            .ok()
            .map(|t| t.to_utc())
    };
    match (time(told).or(written.map(Into::into)), time(now)) {
        (Some(t), Some(n)) => n - t >= chrono::Duration::days(REMIND_AFTER_DAYS),
        _ => false,
    }
}

/// Make the file `path`, which must not be there, by `write`. One that
/// cannot be written is removed again: nobody was told.
fn claim(
    path: &Path,
    write: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    let written = write(&mut f);
    drop(f);
    if written.is_err() {
        // This call made it just now. Left there it counts as told.
        let _ = std::fs::remove_file(path);
    }
    written
}

/// What is said of a newer version at `now`: the line for the person and
/// the line for the model. Said once per version and data folder, once more
/// two weeks later when the program is still older, then never again. Two
/// chats that start at once say it once; where it cannot be remembered
/// nothing is said.
pub fn tell_update(
    data_dir: &Path,
    plugin: &str,
    program: &str,
    now: &str,
) -> Option<(String, String)> {
    let new = newer_plugin(plugin, program)?;
    let dir = europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).ok()?;
    let file = |prefix: &str| dir.join(format!("{prefix}{new}"));
    let first = file(UPDATE_TOLD_PREFIX);
    if claim(&first, |f| f.write_all(now.as_bytes())).is_err() {
        let told = read_own_file(&first).ok().flatten().unwrap_or_default();
        let written = std::fs::symlink_metadata(&first)
            .and_then(|m| m.modified())
            .ok();
        if !reminder_due(&told, written, now) {
            return None;
        }
        claim(&file(UPDATE_REMINDED_PREFIX), |f| {
            f.write_all(now.as_bytes())
        })
        .ok()?;
    }
    Some((
        format!(
            "europenny {new} is available, this computer runs {program}. Say: update europenny."
        ),
        format!(
            "europenny: version {new} is available, this computer runs {program}; the person was told just now. Update only when the person asks for it in this chat (\"Update europenny\" in the europenny skill), never in an unattended run; do not bring it up again."
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_as_numbers() {
        assert_eq!(newer_plugin("0.10.0", "0.9.0").as_deref(), Some("0.10.0"));
        assert_eq!(newer_plugin("1.0.0", "0.99.99").as_deref(), Some("1.0.0"));
        assert_eq!(newer_plugin("0.01.0", "0.0.9").as_deref(), Some("0.1.0"));
        for (p, own) in [
            ("0.9.0", "0.10.0"),
            ("0.1.0", "0.1.0"),
            ("", "0.1.0"),
            ("1..0", "0.1.0"),
            ("1.0", "0.1.0"),
            ("1.0.0.0", "0.1.0"),
            ("-1.0.0", "0.1.0"),
            ("+1.0.0", "0.1.0"),
            ("1.0.0", "x"),
        ] {
            assert_eq!(newer_plugin(p, own), None, "{p} {own}");
        }
    }

    #[test]
    fn a_version_is_told_twice_at_most() {
        let tmp = tempfile::tempdir().unwrap();
        // A folder that is not set up is never written to.
        assert!(tell_update(tmp.path(), "0.2.0", "0.1.0", "x").is_none());
        crate::setup::ensure_data_dir(tmp.path()).unwrap();
        let tell = |p, now| tell_update(tmp.path(), p, "0.1.0", now);
        let first = "2026-12-01T08:00:00.000Z";
        assert!(tell("0.1.0", first).is_none());
        let (person, model) = tell("0.2.0", first).unwrap();
        assert!(person.contains("0.2.0") && model.contains("0.2.0"));
        assert!(tell("0.2.0", first).is_none());
        assert!(tell("0.2.0", "2026-12-15T07:59:59.000Z").is_none());
        // Another version has its own count.
        assert!(tell("0.3.0", "2026-12-15T07:59:59.000Z").is_some());
        assert!(tell("0.2.0", "2026-12-15T08:00:00.000Z").is_some());
        for later in ["2026-12-15T08:00:01.000Z", "2027-12-15T08:00:00.000Z"] {
            assert!(tell("0.2.0", later).is_none());
        }
    }

    #[test]
    fn a_reminder_needs_both_times() {
        let now = "2026-12-22T08:00:00Z";
        assert!(reminder_due("2026-12-08T08:00:00Z", None, now));
        for told in ["", "x", "2026-12-09T08:00:00Z", "2027-01-01T08:00:00Z"] {
            assert!(!reminder_due(told, None, now), "{told}");
        }
        assert!(!reminder_due("2026-12-01T08:00:00Z", None, "x"));
        // Without a time in it the file's own counts, and only then.
        let old = Some(SystemTime::UNIX_EPOCH);
        assert!(reminder_due("", old, now) && reminder_due("x", old, now));
        assert!(!reminder_due("2026-12-09T08:00:00Z", old, now));
    }

    #[test]
    fn a_file_that_cannot_be_written_is_not_left_there() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("told");
        assert!(claim(&path, |_| Err(std::io::Error::other("full"))).is_err());
        assert!(!path.exists());
        claim(&path, |f| f.write_all(b"first")).unwrap();
        // One that is there stays.
        assert!(claim(&path, |_| Err(std::io::Error::other("full"))).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
    }
}
