//! Profiles a session wrote, stored in the data folder.
//!
//! A stored profile lives at `<data>/_europenny/profiles/<name>.toml`. Which
//! names are accepted is decided by [`profile_name_problem`], a pure function
//! on the string: lowercase ASCII letters, digits and hyphens, 1 to 40
//! characters, starting with a letter or digit and not ending with a hyphen,
//! never a Windows device name, never the name of a built-in profile. The
//! path is built from the checked name only, so no path part can reach it.
//!
//! [`write_profile`] never deletes a file. It refuses to replace a different
//! stored profile unless asked to; a write goes to `<name>.toml.tmp` in the
//! profiles folder and is renamed over the target.

use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::{BankError, Result};
use crate::profile::{BUILTIN_PROFILES, Profile};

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
    if BUILTIN_PROFILES.contains(&name) {
        return Some(format!(
            "{name:?} is a built-in profile; a stored profile cannot replace it, choose another name"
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

/// Where a profile came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileSource {
    /// Embedded in the binary.
    Builtin,
    /// Stored in the data folder.
    Stored,
}

/// A built-in profile, or one stored in `data_dir`, by name.
pub fn named_profile(name: &str, data_dir: Option<&Path>) -> Result<(Profile, ProfileSource)> {
    let name = name.trim();
    if BUILTIN_PROFILES.contains(&name) {
        return Ok((Profile::builtin(name)?, ProfileSource::Builtin));
    }
    let known = || {
        let mut all: Vec<String> = BUILTIN_PROFILES.iter().map(|s| s.to_string()).collect();
        if let Some(d) = data_dir {
            all.extend(stored_profiles(d));
        }
        all.join(", ")
    };
    let Some(data) = data_dir else {
        return Err(BankError::UnknownProfile(name.to_string()));
    };
    let path = stored_profile_path(data, name)?;
    if !path.is_file() {
        return Err(BankError::Profile(format!(
            "no profile {name:?}; known: {}",
            known()
        )));
    }
    Ok((Profile::load(&path)?, ProfileSource::Stored))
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
/// data folder's write lock. Refused: a bad name, a built-in name, a text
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
    let outcome = match std::fs::symlink_metadata(&target) {
        Err(_) => ProfileOutcome::Created,
        Ok(m) if !m.is_file() || m.file_type().is_symlink() => {
            return Err(BankError::Refused(format!(
                "{rel} exists and is not a plain file; nothing was written"
            )));
        }
        Ok(_) => {
            let old = std::fs::read(&target).map_err(io(&target))?;
            if old == text.as_bytes() {
                return Ok(ProfileWritten {
                    name: name.to_string(),
                    path: rel,
                    sha256,
                    outcome: ProfileOutcome::Unchanged,
                });
            }
            if !replace {
                return Err(BankError::Refused(format!(
                    "a different profile {name:?} is stored at {rel}; give replace to overwrite it, or choose another name"
                )));
            }
            ProfileOutcome::Replaced
        }
    };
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

/// The temporary file name a profile is written to before the rename:
/// hidden, unique per process and moment, never the target's name.
pub fn temp_profile_name(name: &str, pid: u32, nanos: u128) -> String {
    format!(".{name}.toml.{pid}-{nanos}.tmp")
}

#[cfg(test)]
mod tests {
    #[test]
    fn temporary_names_are_unique_and_never_the_target() {
        let a = super::temp_profile_name("musterbank-nord", 42, 1);
        assert_eq!(a, ".musterbank-nord.toml.42-1.tmp");
        assert_ne!(a, super::temp_profile_name("musterbank-nord", 42, 2));
        assert_ne!(a, super::temp_profile_name("musterbank-nord", 43, 1));
        assert!(!a.ends_with(".toml"));
    }

    use super::*;

    const BEISPIEL: &str = r#"
name = "beispielbank"
delimiter = ";"
date_format = "dd.mm.yyyy"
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
            "c24",
            "bänk",
            "bank 1",
            long.as_str(),
        ] {
            assert!(profile_name_problem(bad).is_some(), "accepted {bad:?}");
            assert!(stored_profile_rel(bad).is_err(), "{bad:?}");
        }
        assert!(
            profile_name_problem("c24")
                .unwrap()
                .contains("built-in profile")
        );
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
    fn profile_text_must_name_itself() {
        assert!(check_profile_text("beispielbank", BEISPIEL).is_ok());
        let err = check_profile_text("other", BEISPIEL).unwrap_err();
        assert!(err.to_string().contains("make them equal"), "{err}");
        assert!(check_profile_text("beispielbank", "nonsense = = 1").is_err());
        assert!(check_profile_text("c24", BEISPIEL).is_err());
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
        let (p, src) = named_profile("beispielbank", Some(data)).unwrap();
        assert_eq!(
            (p.columns.payee.as_str(), src),
            ("Empfaenger", ProfileSource::Stored)
        );
        let (c24, src) = named_profile("c24", Some(data)).unwrap();
        assert_eq!((c24.name.as_str(), src), ("c24", ProfileSource::Builtin));
        let err = named_profile("nobank", Some(data)).unwrap_err().to_string();
        assert!(err.contains("known: c24, beispielbank"), "{err}");
        assert!(named_profile("nobank", None).is_err());
        assert!(named_profile("../x", Some(data)).is_err());
        // A built-in name is never stored.
        let c24_text = BEISPIEL.replace("beispielbank", "c24");
        assert!(write_profile(data, "c24", &c24_text, true).is_err());
        assert!(!data.join("_europenny/profiles/c24.toml").exists());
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
