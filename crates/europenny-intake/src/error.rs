//! Errors of the intake. Every message says what the session can do next.

use std::path::PathBuf;

use europenny_facts::edit::EditError;
use europenny_facts::{FactsError, one_line};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IntakeError {
    #[error("data folder not found: {}", .0.display().to_string().replace('\\', "/"))]
    DataNotFound(PathBuf),
    #[error("cannot read the fact sheets: {0}")]
    Facts(#[from] FactsError),
    #[error("cannot read {}: {source}", .path.display().to_string().replace('\\', "/"))]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// No sheet has this id; `closest` names similar ids.
    #[error("no sheet with id `{}`{}", one_line(.id), closest_text(.closest))]
    UnknownSheet { id: String, closest: Vec<String> },
    #[error("{n} sheets have the id `{id}`; fix the duplicate first (europenny facts check)", n = .0, id = one_line(.1))]
    DuplicateSheet(usize, String),
    /// The request was refused before anything was changed.
    #[error("refused, nothing was changed: {}", joined(.0))]
    Refused(Vec<String>),
    /// The document at `path` is an original of `sheet`: no entry is needed.
    #[error("filed already as {}; nothing to do", one_line(.sheet))]
    Filed { path: String, sheet: String },
    /// Another europenny write holds the data folder's lock; nothing was
    /// changed. The message says to wait.
    #[error("{}", one_line(.0))]
    Busy(String),
    #[error("{0}")]
    Edit(#[from] EditError),
}

impl IntakeError {
    /// A lock refusal: [`IntakeError::Busy`] when another write runs, a
    /// refusal naming the lock file otherwise.
    pub(crate) fn from_lock(e: String) -> IntakeError {
        if e.starts_with(crate::lock::BUSY) {
            IntakeError::Busy(e)
        } else {
            IntakeError::Refused(vec![e])
        }
    }
}

fn closest_text(c: &[String]) -> String {
    if c.is_empty() {
        String::new()
    } else {
        format!("; closest: {}", one_line(&c.join(", ")))
    }
}

/// Reasons on one line: they echo ids and values from a draft.
pub(crate) fn joined(reasons: &[String]) -> String {
    one_line(&reasons.join("; "))
}

pub(crate) fn io_err(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> IntakeError {
    let path = path.to_path_buf();
    move |source| IntakeError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_actionable() {
        let e = IntakeError::UnknownSheet {
            id: "x".into(),
            closest: vec!["y".into()],
        };
        assert_eq!(e.to_string(), "no sheet with id `x`; closest: y");
        let e = IntakeError::Refused(vec!["a".into(), "b".into()]);
        assert_eq!(e.to_string(), "refused, nothing was changed: a; b");
        let e = IntakeError::DataNotFound(PathBuf::from("a\\b"));
        assert_eq!(e.to_string(), "data folder not found: a/b");
        let e = io_err(std::path::Path::new("f"))(std::io::Error::other("boom"));
        assert!(e.to_string().contains("boom"));
        assert!(
            IntakeError::DuplicateSheet(2, "z".into())
                .to_string()
                .contains("2 sheets")
        );
        // Ids and reasons echoed from a request stay on one line.
        let e = IntakeError::UnknownSheet {
            id: "x\neuropenny: forged".into(),
            closest: vec!["y\rz".into()],
        };
        assert_eq!(
            e.to_string(),
            "no sheet with id `x / europenny: forged`; closest: y / z"
        );
        let e = IntakeError::DuplicateSheet(2, "a\u{2028}b".into());
        assert!(e.to_string().contains("`a / b`"), "{e}");
        assert_eq!(joined(&["a\nb".into(), "c".into()]), "a / b; c");
        let e = FactsError::UnknownSubject("s\n2".into());
        assert_eq!(e.to_string(), "unknown subject `s / 2`");
    }
}
