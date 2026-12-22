//! Pure decisions on strings: session ids, topics, transcript paths, the
//! areas of a data folder.

use std::path::Path;

use europenny_intake::IntakeConfig;

/// Longest session id.
pub const MAX_SESSION_CHARS: usize = 100;
/// Longest topic.
pub const MAX_TOPIC_CHARS: usize = 60;

/// Why `id` is not a session id, if it is not: 1 to 100 lowercase ASCII
/// letters, digits, `-` and `_`, starting with a letter or digit. A session
/// id names a file (`notes/<id>.md`), so it is held to file name rules that
/// mean the same on every file system; a case-insensitive one included.
pub fn session_id_problem(id: &str) -> Option<String> {
    let shown: String = europenny_facts::one_line(id).chars().take(40).collect();
    if id.is_empty() {
        return Some("the session id is empty".into());
    }
    if id.chars().count() > MAX_SESSION_CHARS {
        return Some(format!(
            "the session id `{shown}...` is longer than {MAX_SESSION_CHARS} characters"
        ));
    }
    let ok = id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && id.as_bytes()[0].is_ascii_alphanumeric();
    (!ok).then(|| {
        format!(
            "the session id `{shown}` may use lowercase letters, digits, `-` and `_` only, starting with a letter or digit"
        )
    })
}

/// Why `topic` is not a topic, if it is not: short kebab-case, lowercase
/// letters and digits in words joined by single `-`, at most 60 characters,
/// for example `pension-top-up`.
pub fn topic_problem(topic: &str) -> Option<String> {
    let shown: String = europenny_facts::one_line(topic).chars().take(60).collect();
    let words_ok = !topic.is_empty()
        && topic.split('-').all(|w| {
            !w.is_empty()
                && w.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !words_ok {
        return Some(format!(
            "the topic `{shown}` must be kebab-case: lowercase letters and digits in words joined by single `-`, for example pension-top-up"
        ));
    }
    (topic.len() > MAX_TOPIC_CHARS).then(|| {
        format!("the topic `{shown}` is longer than {MAX_TOPIC_CHARS} characters; keep it short")
    })
}

/// True for a network or device path, judged on the text only: such a path
/// is never opened (a network share can hang, a device is not a file).
pub fn is_network_or_device(p: &str) -> bool {
    p.starts_with("\\\\") || p.starts_with("//")
}

/// Why `p` is not usable as a transcript path, if it is not: it must be
/// absolute, end with `.jsonl` (Codex: also `.jsonl.zst`), be no network or device path and hold no
/// control characters. A pure decision on the text.
pub fn transcript_path_problem(p: &str) -> Option<String> {
    let shown: String = europenny_facts::one_line(p).chars().take(120).collect();
    if p.trim().is_empty() {
        return Some("the transcript path is empty".into());
    }
    if p.chars().any(char::is_control) {
        return Some(format!(
            "the transcript path `{shown}` holds control characters"
        ));
    }
    if is_network_or_device(p) {
        return Some(format!(
            "the transcript path `{shown}` is a network or device path; such paths are not read"
        ));
    }
    if !Path::new(p).is_absolute() {
        return Some(format!("the transcript path `{shown}` is not absolute"));
    }
    let jsonl = Path::new(p)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
        || crate::client::Client::of(p) == crate::client::Client::Codex;
    (!jsonl).then(|| format!("the transcript path `{shown}` does not end with .jsonl"))
}

/// Why `root` is not usable as a transcript root, if it is not: absolute,
/// no network or device path, no control characters. A pure decision.
pub fn root_problem(root: &str) -> Option<String> {
    let shown: String = europenny_facts::one_line(root).chars().take(120).collect();
    if root.chars().any(char::is_control) {
        return Some(format!("the root `{shown}` holds control characters"));
    }
    if is_network_or_device(root) {
        return Some(format!(
            "the root `{shown}` is a network or device path; such paths are not listed"
        ));
    }
    (!Path::new(root).is_absolute()).then(|| format!("the root `{shown}` is not an absolute path"))
}

/// The areas of a data folder: its vaults (top-level folders with a sheets
/// folder) and its index roots, sorted. Folders that are hidden, links or
/// the inbox are never areas.
pub fn areas(cfg: &IntakeConfig) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&cfg.data_dir) {
        for e in rd.filter_map(Result::ok) {
            let name = e.file_name().to_string_lossy().into_owned();
            let plain = std::fs::symlink_metadata(e.path())
                .is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink());
            if plain
                && europenny_intake::is_area_name(&name, &cfg.inbox_dir)
                && e.path().join(cfg.facts.sheets_dir()).is_dir()
            {
                out.push(name);
            }
        }
    }
    if let Ok(scope) = europenny_intake::IndexScope::load(cfg) {
        out.extend(
            scope
                .roots
                .into_iter()
                .filter(|r| europenny_intake::is_area_name(r, &cfg.inbox_dir)),
        );
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids() {
        assert!(session_id_problem("6f1c2a3b-0d4e-4c5f-9a8b-7c6d5e4f3a2b").is_none());
        assert!(session_id_problem("agent_1").is_none());
        for bad in [
            "",
            "-x",
            "_x",
            "Upper",
            "a/b",
            "a\\b",
            "..",
            "a.b",
            "a b",
            "con:x",
            &"a".repeat(101),
        ] {
            assert!(session_id_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn topics() {
        assert!(topic_problem("pension-top-up").is_none());
        assert!(topic_problem("rent2027").is_none());
        for bad in [
            "",
            "Pension",
            "pension--x",
            "-x",
            "x-",
            "a_b",
            "a b",
            "ä",
            &"a".repeat(61),
        ] {
            assert!(topic_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn transcript_paths_and_roots() {
        let abs = if cfg!(windows) {
            "C:/Users/model/t/s.jsonl"
        } else {
            "/home/model/t/s.jsonl"
        };
        assert!(transcript_path_problem(abs).is_none());
        assert!(transcript_path_problem(&abs.replace(".jsonl", ".JSONL")).is_none());
        for bad in [
            "",
            "relative/s.jsonl",
            "\\\\server\\share\\s.jsonl",
            "//server/share/s.jsonl",
            "\\\\?\\C:\\s.jsonl",
            &abs.replace(".jsonl", ".txt"),
            &abs.replace("s.jsonl", "s\n.jsonl"),
        ] {
            assert!(transcript_path_problem(bad).is_some(), "{bad:?}");
        }
        let root = abs.trim_end_matches("/s.jsonl");
        assert!(root_problem(root).is_none());
        assert!(root_problem("projects").is_some());
        assert!(root_problem("\\\\server\\x").is_some());
        assert!(root_problem("//server/x").is_some());
        assert!(is_network_or_device("\\\\.\\pipe\\x"));
        assert!(!is_network_or_device("C:/x"));
    }

    #[test]
    fn areas_are_vaults_and_index_roots() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        for f in ["wohnen/akten", "auto", "_europenny", ".git", "eingang"] {
            std::fs::create_dir_all(d.join(f)).unwrap();
        }
        let cfg = IntakeConfig::new(d);
        assert_eq!(areas(&cfg), ["auto", "wohnen"]);
        // Configured roots: the vaults stay areas.
        std::fs::write(
            d.join("_europenny/europenny.toml"),
            "[index]\nroots = [\"auto\"]\n",
        )
        .unwrap();
        assert_eq!(areas(&cfg), ["auto", "wohnen"]);
        std::fs::write(d.join("_europenny/europenny.toml"), "[index]\nroots = []\n").unwrap();
        assert_eq!(areas(&cfg), ["wohnen"]);
    }
}
