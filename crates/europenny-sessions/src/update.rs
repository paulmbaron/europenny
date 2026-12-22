//! The hint that a newer version is there. europenny never looks on the
//! network: the plugin, which Claude Code updates, names its own version to
//! the program, and an older program says so once per version and data
//! folder.

use std::path::Path;

use crate::queue::SESSIONS_DIR;

/// The start of the name of the empty file in `_europenny/sessions/` that
/// says the person was told of a version; the version follows.
pub const UPDATE_TOLD_PREFIX: &str = "update-told-";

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

/// What is said of a newer version, when it was not said before on this
/// data folder: the line for the person and the line for the model. Two
/// chats that start at once say it once; where it cannot be remembered
/// nothing is said.
pub fn tell_update_once(data_dir: &Path, plugin: &str, program: &str) -> Option<(String, String)> {
    let new = newer_plugin(plugin, program)?;
    let dir = europenny_intake::tool_subdir(data_dir, &[SESSIONS_DIR]).ok()?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(format!("{UPDATE_TOLD_PREFIX}{new}")))
        .ok()?;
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
    fn a_version_is_told_once_per_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let tell = |p| tell_update_once(tmp.path(), p, "0.1.0");
        assert!(tell("0.1.0").is_none());
        let (person, model) = tell("0.2.0").unwrap();
        assert!(person.contains("0.2.0") && model.contains("0.2.0"));
        assert!(tell("0.2.0").is_none());
        assert!(tell("0.3.0").is_some());
    }
}
