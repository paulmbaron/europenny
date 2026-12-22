//! Profiles a session wrote, stored in the data folder.
//!
//! A stored profile lives at `<data>/_europenny/profiles/<name>.toml`. Which
//! names are accepted is decided by [`profile_name_problem`], a pure function
//! on the string: lowercase ASCII letters, digits and hyphens, 1 to 40
//! characters, starting with a letter or digit and not ending with a hyphen,
//! never a Windows device name. The
//! path is built from the checked name only, so no path part can reach it.
//!
//! [`write_profile`] never deletes a file. It refuses to replace a different
//! stored profile unless asked to; a write goes to `<name>.toml.tmp` in the
//! profiles folder and is renamed over the target.

use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{BankError, NEWER_VERSION, Result};
use crate::profile::Profile;

/// The folder of the data folder that europenny owns.
pub const EUROPENNY_DIR: &str = "_europenny";
/// The folder inside [`EUROPENNY_DIR`] that holds stored profiles.
pub const PROFILES_DIR: &str = "profiles";
/// Longest profile name.
pub const MAX_PROFILE_NAME: usize = 40;

/// Names Windows reserves for devices, in any case and with any extension.
const DEVICE_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Why `name` cannot be a stored profile's name; `None` when it can.
pub fn profile_name_problem(name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("the profile name is empty".to_string());
    }
    if name.chars().count() > MAX_PROFILE_NAME {
        return Some(format!(
            "the profile name is longer than {MAX_PROFILE_NAME} characters"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Some(format!(
            "profile name {name:?}: only lowercase letters a-z, digits and hyphens, for example \"beispielbank-giro\""
        ));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Some(format!(
            "profile name {name:?} must start and end with a letter or digit"
        ));
    }
    if DEVICE_NAMES.contains(&name) {
        return Some(format!(
            "{name:?} is reserved by Windows; choose another name"
        ));
    }
    None
}

/// The stored profile's path relative to the data folder, with forward
/// slashes: `_europenny/profiles/<name>.toml`.
pub fn stored_profile_rel(name: &str) -> Result<String> {
    match profile_name_problem(name) {
        Some(p) => Err(BankError::Refused(p)),
        None => Ok(format!("{EUROPENNY_DIR}/{PROFILES_DIR}/{name}.toml")),
    }
}

/// The stored profile's path in `data_dir`.
pub fn stored_profile_path(data_dir: &Path, name: &str) -> Result<PathBuf> {
    stored_profile_rel(name)?;
    Ok(data_dir
        .join(EUROPENNY_DIR)
        .join(PROFILES_DIR)
        .join(format!("{name}.toml")))
}

/// The profile stored in `data_dir` under `name`. A name that is not
/// installed is refused with the installed names and where profiles come
/// from (`europenny bank profile-install`, the repository's `profiles/`
/// folder, or `profile_write`).
pub fn named_profile(name: &str, data_dir: Option<&Path>) -> Result<Profile> {
    let name = name.trim();
    let Some(data) = data_dir else {
        return Err(BankError::UnknownProfile(name.to_string()));
    };
    let path = stored_profile_path(data, name)?;
    if !path.is_file() {
        let known = stored_profiles(data);
        return Err(BankError::Profile(format!(
            "no profile {name:?} is installed (installed: {}); install one with `europenny bank profile-install <folder>` from the repository's profiles/ folder, or write one with profile_write",
            if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            }
        )));
    }
    // It was checked when it was stored: what this version does not know
    // comes from a newer one.
    Profile::load(&path).map_err(|e| match e {
        BankError::Profile(why)
            if why.lines().any(|l| {
                l.starts_with("unknown field `") || l.starts_with("unknown variant `")
            }) =>
        {
            let short = why.lines().last().unwrap_or_default();
            BankError::Profile(format!(
                "{EUROPENNY_DIR}/{PROFILES_DIR}/{name}.toml: {NEWER_VERSION} ({})",
                short.split(", expected ").next().unwrap_or(short)
            ))
        }
        e => e,
    })
}

/// Names of the profiles stored in `data_dir`, sorted. Files whose name is
/// not a valid profile name are left out.
pub fn stored_profiles(data_dir: &Path) -> Vec<String> {
    let dir = data_dir.join(EUROPENNY_DIR).join(PROFILES_DIR);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".toml").map(str::to_string)
        })
        .filter(|n| profile_name_problem(n).is_none())
        .collect();
    names.sort();
    names
}

/// What [`write_profile`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileOutcome {
    /// A new file.
    Created,
    /// A different stored profile was replaced, as asked.
    Replaced,
    /// The same text was already stored; nothing changed.
    Unchanged,
}

/// The result of [`write_profile`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProfileWritten {
    /// The profile's name.
    pub name: String,
    /// Path relative to the data folder.
    pub path: String,
    /// SHA-256 of the stored text.
    pub sha256: String,
    /// What happened.
    pub outcome: ProfileOutcome,
}

/// Check a profile text for storing under `name`: it parses and validates,
/// and its `name` field equals `name`.
pub fn check_profile_text(name: &str, text: &str) -> Result<Profile> {
    stored_profile_rel(name)?;
    let profile = Profile::from_toml_str(text)?;
    if profile.name != name {
        return Err(BankError::Refused(format!(
            "the profile says name = {:?} but is to be stored as {name:?}; make them equal",
            profile.name
        )));
    }
    Ok(profile)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> BankError + '_ {
    move |source| BankError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// `dir` as a real folder: created when missing (never through a link), a
/// link or a file is refused.
fn real_dir(dir: &Path) -> Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => Err(BankError::Refused(format!(
            "{} is a link; europenny writes profiles only into a real folder",
            dir.display()
        ))),
        Ok(m) if m.is_dir() => Ok(()),
        Ok(_) => Err(BankError::Refused(format!(
            "{} is not a folder",
            dir.display()
        ))),
        Err(_) => std::fs::create_dir(dir).map_err(io(dir)),
    }
}

/// Store `text` as the profile `name` in `data_dir`. The caller holds the
/// data folder's write lock. Refused: a bad name, a text
/// that does not parse or names another profile, and a different stored
/// profile of that name unless `replace`. The same text again changes
/// nothing. Nothing is ever deleted.
pub fn write_profile(
    data_dir: &Path,
    name: &str,
    text: &str,
    replace: bool,
) -> Result<ProfileWritten> {
    check_profile_text(name, text)?;
    let rel = stored_profile_rel(name)?;
    if !data_dir.is_dir() {
        return Err(BankError::Refused(format!(
            "data folder {} not found",
            data_dir.display()
        )));
    }
    let europenny = data_dir.join(EUROPENNY_DIR);
    real_dir(&europenny)?;
    let dir = europenny.join(PROFILES_DIR);
    real_dir(&dir)?;
    let root = std::fs::canonicalize(data_dir).map_err(io(data_dir))?;
    let canon = std::fs::canonicalize(&dir).map_err(io(&dir))?;
    if canon != root.join(EUROPENNY_DIR).join(PROFILES_DIR) {
        return Err(BankError::Refused(format!(
            "{} does not lie at {rel} inside the data folder",
            dir.display()
        )));
    }
    let target = dir.join(format!("{name}.toml"));
    let sha256 = sha256_hex(text.as_bytes());
    let outcome = existing_outcome(&target, text, name, &rel, replace)?;
    if outcome == ProfileOutcome::Unchanged {
        return Ok(ProfileWritten {
            name: name.to_string(),
            path: rel,
            sha256,
            outcome,
        });
    }
    // A fresh temporary file, never an existing one: `create_new` fails
    // when the name exists, so nothing is written through a link someone
    // placed there. The rename then replaces the directory entry of the
    // target; a hard link to the old file elsewhere keeps the old content.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = dir.join(temp_profile_name(name, std::process::id(), nanos));
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    BankError::Refused(format!(
                        "the temporary file {} exists already; nothing was written",
                        tmp.display()
                    ))
                } else {
                    io(&tmp)(e)
                }
            })?;
        f.write_all(text.as_bytes()).map_err(io(&tmp))?;
        f.sync_all().map_err(io(&tmp))?;
    }
    std::fs::rename(&tmp, &target).map_err(io(&target))?;
    Ok(ProfileWritten {
        name: name.to_string(),
        path: rel,
        sha256,
        outcome,
    })
}

/// What a write of `text` to `target` would do: create, leave unchanged,
/// replace (only with `replace`), or refuse.
fn existing_outcome(
    target: &Path,
    text: &str,
    name: &str,
    rel: &str,
    replace: bool,
) -> Result<ProfileOutcome> {
    match std::fs::symlink_metadata(target) {
        Err(_) => Ok(ProfileOutcome::Created),
        Ok(m) if !m.is_file() || m.file_type().is_symlink() => Err(BankError::Refused(format!(
            "{rel} exists and is not a plain file; nothing was written"
        ))),
        Ok(_) => {
            let old = std::fs::read(target).map_err(io(target))?;
            if old == text.as_bytes() {
                Ok(ProfileOutcome::Unchanged)
            } else if replace {
                Ok(ProfileOutcome::Replaced)
            } else {
                Err(BankError::Refused(format!(
                    "a different profile {name:?} is stored at {rel}; give replace to overwrite it, or choose another name"
                )))
            }
        }
    }
}

/// What [`write_profile`] would do, writing and creating nothing: every
/// check of the real write (the name, the text, the data folder, no link
/// on the way, a different stored profile of that name without
/// `replace`), for a dry run.
pub fn profile_write_plan(
    data_dir: &Path,
    name: &str,
    text: &str,
    replace: bool,
) -> Result<ProfileWritten> {
    check_profile_text(name, text)?;
    let rel = stored_profile_rel(name)?;
    if !data_dir.is_dir() {
        return Err(BankError::Refused(format!(
            "data folder {} not found",
            data_dir.display()
        )));
    }
    let europenny = data_dir.join(EUROPENNY_DIR);
    let dir = europenny.join(PROFILES_DIR);
    for d in [&europenny, &dir] {
        match std::fs::symlink_metadata(d) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(BankError::Refused(format!(
                    "{} is a link; europenny writes profiles only into a real folder",
                    d.display()
                )));
            }
            Ok(m) if !m.is_dir() => {
                return Err(BankError::Refused(format!(
                    "{} is not a folder",
                    d.display()
                )));
            }
            _ => {}
        }
    }
    let outcome = existing_outcome(&dir.join(format!("{name}.toml")), text, name, &rel, replace)?;
    Ok(ProfileWritten {
        name: name.to_string(),
        path: rel,
        sha256: sha256_hex(text.as_bytes()),
        outcome,
    })
}

/// A file of a profile folder that is a link: a pure decision on the
/// names and their kinds; the first link found refuses the folder.
pub fn linked_folder_file(entries: &[(String, bool)]) -> Option<String> {
    entries.iter().find(|(_, link)| *link).map(|(n, _)| {
        format!("{n:?} in the profile folder is a link; europenny reads only plain files there, it does not follow links")
    })
}

/// The temporary file name a profile is written to before the rename:
/// hidden, unique per process and moment, never the target's name.
pub fn temp_profile_name(name: &str, pid: u32, nanos: u128) -> String {
    format!(".{name}.toml.{pid}-{nanos}.tmp")
}

/// The profile file of a contributed profile folder.
pub const FOLDER_PROFILE: &str = "profile.toml";
/// The stem of the sample export of a contributed profile folder
/// (`sample.csv`, `sample.tsv`, ...).
pub const FOLDER_SAMPLE_STEM: &str = "sample";
/// The expected dry-run report of a contributed profile folder.
pub const FOLDER_EXPECTED: &str = "expected.txt";

/// The files of a contributed profile folder, by name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileFolder {
    /// The profile ([`FOLDER_PROFILE`]).
    pub profile: String,
    /// The synthetic sample export in the bank's layout.
    pub sample: String,
    /// The expected report of a dry run on the sample, when present.
    pub expected: Option<String>,
}

/// Which files of a folder make it a profile folder: a pure decision on
/// the file names. Required: `profile.toml` and exactly one
/// `sample.<ext>`; `expected.txt` is optional for installing and required
/// by the repository's own test. Anything else is refused, so that a
/// folder with more in it is looked at before it is installed.
pub fn profile_folder_files(names: &[String]) -> std::result::Result<ProfileFolder, String> {
    let has = |n: &str| names.iter().any(|x| x == n);
    if !has(FOLDER_PROFILE) {
        return Err(format!("the folder has no {FOLDER_PROFILE}"));
    }
    let samples: Vec<&String> = names
        .iter()
        .filter(|n| {
            n.split_once('.')
                .is_some_and(|(stem, ext)| stem == FOLDER_SAMPLE_STEM && !ext.is_empty())
        })
        .collect();
    let [sample] = samples.as_slice() else {
        return Err(format!(
            "the folder needs exactly one sample export ({FOLDER_SAMPLE_STEM}.csv or the like), it has {}",
            samples.len()
        ));
    };
    if let Some(other) = names
        .iter()
        .find(|n| *n != FOLDER_PROFILE && *n != FOLDER_EXPECTED && n != sample)
    {
        return Err(format!(
            "the folder holds {other:?}; a profile folder holds {FOLDER_PROFILE}, one sample export and {FOLDER_EXPECTED}"
        ));
    }
    Ok(ProfileFolder {
        profile: FOLDER_PROFILE.to_string(),
        sample: (*sample).clone(),
        expected: has(FOLDER_EXPECTED).then(|| FOLDER_EXPECTED.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_in_a_profile_folder_is_named() {
        let plain = vec![
            ("profile.toml".to_string(), false),
            ("sample.csv".to_string(), false),
        ];
        assert_eq!(linked_folder_file(&plain), None);
        let mut linked = plain.clone();
        linked.push(("expected.txt".to_string(), true));
        let e = linked_folder_file(&linked).unwrap();
        assert!(
            e.contains("\"expected.txt\"") && e.contains("does not follow links"),
            "{e}"
        );
    }

    #[test]
    fn the_plan_of_a_write_checks_what_the_write_checks_and_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let text = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/bank/profiles/musterbank-nord.toml"),
        )
        .unwrap();
        let plan = profile_write_plan(data, "musterbank-nord", &text, false).unwrap();
        assert_eq!(plan.outcome, ProfileOutcome::Created);
        assert!(
            !data.join(EUROPENNY_DIR).exists(),
            "the plan creates nothing"
        );
        write_profile(data, "musterbank-nord", &text, false).unwrap();
        let same = profile_write_plan(data, "musterbank-nord", &text, false).unwrap();
        assert_eq!(same.outcome, ProfileOutcome::Unchanged);
        let other = format!("{text}\n# changed\n");
        let e = profile_write_plan(data, "musterbank-nord", &other, false)
            .unwrap_err()
            .to_string();
        let real = write_profile(data, "musterbank-nord", &other, false)
            .unwrap_err()
            .to_string();
        assert_eq!(e, real);
        assert!(e.contains("a different profile"), "{e}");
        assert_eq!(
            profile_write_plan(data, "musterbank-nord", &other, true)
                .unwrap()
                .outcome,
            ProfileOutcome::Replaced
        );
        assert!(
            profile_write_plan(&data.join("missing"), "musterbank-nord", &text, false).is_err()
        );
    }

    #[test]
    fn temporary_names_are_unique_and_never_the_target() {
        let a = super::temp_profile_name("musterbank-nord", 42, 1);
        assert_eq!(a, ".musterbank-nord.toml.42-1.tmp");
        assert_ne!(a, super::temp_profile_name("musterbank-nord", 42, 2));
        assert_ne!(a, super::temp_profile_name("musterbank-nord", 43, 1));
        assert!(!a.ends_with(".toml"));
    }

    const BEISPIEL: &str = r#"
name = "beispielbank"
delimiter = ";"
date_format = "dd.mm.yyyy"
currency = "EUR"
default_account = "DE00300000000012345678"
[amount]
decimal_separator = ","
[columns]
booking_date = "Datum"
amount = "Betrag"
payee = "Name"
"#;

    /// Strings only: no file system.
    #[test]
    fn profile_names_are_decided_on_the_string() {
        for ok in ["beispielbank", "bank-2", "a", "x1-y2-z3"] {
            assert_eq!(profile_name_problem(ok), None, "{ok}");
            assert_eq!(
                stored_profile_rel(ok).unwrap(),
                format!("_europenny/profiles/{ok}.toml")
            );
        }
        let long = "a".repeat(41);
        for bad in [
            "",
            "Bank",
            "bank_1",
            "bank.toml",
            "../evil",
            "..",
            ".",
            "a/b",
            "a\\b",
            "c:",
            "-bank",
            "bank-",
            "con",
            "nul",
            "lpt1",
            "bänk",
            "bank 1",
            long.as_str(),
        ] {
            assert!(profile_name_problem(bad).is_some(), "accepted {bad:?}");
            assert!(stored_profile_rel(bad).is_err(), "{bad:?}");
        }
        let p = stored_profile_path(Path::new("data"), "beispielbank").unwrap();
        assert_eq!(
            p,
            Path::new("data")
                .join("_europenny")
                .join("profiles")
                .join("beispielbank.toml")
        );
        assert!(stored_profile_path(Path::new("data"), "../x").is_err());
    }

    #[test]
    fn a_profile_folder_is_decided_by_its_file_names() {
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let f =
            profile_folder_files(&names(&["profile.toml", "sample.csv", "expected.txt"])).unwrap();
        assert_eq!(
            (f.sample.as_str(), f.expected.as_deref()),
            ("sample.csv", Some("expected.txt"))
        );
        let f = profile_folder_files(&names(&["sample.tsv", "profile.toml"])).unwrap();
        assert_eq!((f.sample.as_str(), f.expected), ("sample.tsv", None));
        for (bad, why) in [
            (vec!["sample.csv"], "no profile.toml"),
            (vec!["profile.toml"], "has 0"),
            (vec!["profile.toml", "sample.csv", "sample.tsv"], "has 2"),
            (vec!["profile.toml", "sample"], "has 0"),
            (
                vec!["profile.toml", "sample.csv", "real.csv"],
                "\"real.csv\"",
            ),
        ] {
            let e = profile_folder_files(&names(&bad)).unwrap_err();
            assert!(e.contains(why), "{bad:?}: {e}");
        }
    }

    #[test]
    fn profile_text_must_name_itself() {
        assert!(check_profile_text("beispielbank", BEISPIEL).is_ok());
        let err = check_profile_text("other", BEISPIEL).unwrap_err();
        assert!(err.to_string().contains("make them equal"), "{err}");
        assert!(check_profile_text("beispielbank", "nonsense = = 1").is_err());
        assert!(check_profile_text("musterbank", BEISPIEL).is_err());
    }

    #[test]
    fn write_list_load_and_refuse_to_replace() {
        let guard = tempfile::tempdir().unwrap();
        let tmp = guard.path().to_path_buf();
        let data = tmp.as_path();
        assert!(stored_profiles(data).is_empty());
        let w = write_profile(data, "beispielbank", BEISPIEL, false).unwrap();
        assert_eq!(w.outcome, ProfileOutcome::Created);
        assert_eq!(w.path, "_europenny/profiles/beispielbank.toml");
        assert_eq!(w.sha256.len(), 64);
        let again = write_profile(data, "beispielbank", BEISPIEL, false).unwrap();
        assert_eq!(again.outcome, ProfileOutcome::Unchanged);
        let changed = BEISPIEL.replace("\"Name\"", "\"Empfaenger\"");
        let err = write_profile(data, "beispielbank", &changed, false).unwrap_err();
        assert!(err.to_string().contains("give replace"), "{err}");
        let r = write_profile(data, "beispielbank", &changed, true).unwrap();
        assert_eq!(r.outcome, ProfileOutcome::Replaced);
        assert_eq!(
            std::fs::read_to_string(stored_profile_path(data, "beispielbank").unwrap()).unwrap(),
            changed
        );
        assert_eq!(stored_profiles(data), ["beispielbank"]);
        let p = named_profile("beispielbank", Some(data)).unwrap();
        assert_eq!(p.columns.payee.as_str(), "Empfaenger");
        let err = named_profile("nobank", Some(data)).unwrap_err().to_string();
        assert!(
            err.contains("no profile \"nobank\" is installed (installed: beispielbank)")
                && err.contains("profile-install")
                && err.contains("profiles/"),
            "{err}"
        );
        assert!(named_profile("nobank", None).is_err());
        assert!(named_profile("../x", Some(data)).is_err());
    }

    #[test]
    fn replacing_never_writes_through_a_hard_link() {
        let guard = tempfile::tempdir().unwrap();
        let tmp = guard.path().to_path_buf();
        let data = tmp.join("data");
        std::fs::create_dir_all(&data).unwrap();
        write_profile(&data, "beispielbank", BEISPIEL, false).unwrap();
        // A second name for the stored file, outside the profiles folder
        // but inside this test's own directory.
        let stored = stored_profile_path(&data, "beispielbank").unwrap();
        let other = tmp.join("other-name.toml");
        std::fs::hard_link(&stored, &other).unwrap();
        let changed = BEISPIEL.replace("\"Name\"", "\"Empfaenger\"");
        write_profile(&data, "beispielbank", &changed, true).unwrap();
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(&other).unwrap(), BEISPIEL);
        // No temporary file is left behind.
        let left: Vec<String> = std::fs::read_dir(stored.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["beispielbank.toml"]);
    }

    #[test]
    fn missing_data_folder_is_refused() {
        let guard = tempfile::tempdir().unwrap();
        let tmp = guard.path().to_path_buf();
        let missing = tmp.join("nope");
        assert!(write_profile(&missing, "beispielbank", BEISPIEL, false).is_err());
        assert!(!missing.exists());
    }
}
