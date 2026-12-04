//! Errors of the intake. Every message says what the session can do next.

use std::path::PathBuf;

use kontor_facts::FactsError;
use kontor_facts::edit::EditError;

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
    #[error("no sheet with id `{id}`{}", closest_text(.closest))]
    UnknownSheet { id: String, closest: Vec<String> },
    #[error("{0} sheets have the id `{1}`; fix the duplicate first (kontor facts check)")]
    DuplicateSheet(usize, String),
    /// The request was refused before anything was changed.
    #[error("refused, nothing was changed: {}", .0.join("; "))]
    Refused(Vec<String>),
    #[error("{0}")]
    Edit(#[from] EditError),
}

fn closest_text(c: &[String]) -> String {
    if c.is_empty() {
        String::new()
    } else {
        format!("; closest: {}", c.join(", "))
    }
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
    }
}
