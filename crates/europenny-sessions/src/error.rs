//! Errors of the sessions crate. Every message says what to do next.

use europenny_facts::one_line;
use europenny_intake::IntakeError;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SessionError {
    #[error("data folder not found: {0}")]
    DataNotFound(String),
    /// The request was refused before anything was changed; every reason.
    #[error("refused, nothing was changed: {}", one_line(&.0.join("; ")))]
    Refused(Vec<String>),
    /// The transcript could not be read as a transcript; it stays queued.
    #[error("the transcript of session `{}` cannot be read: {}; it stays in the queue as unreadable", one_line(.session), one_line(.reason))]
    Unreadable { session: String, reason: String },
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    /// The lock, the run log or a write of the intake crate.
    #[error("{0}")]
    Intake(#[from] IntakeError),
}

impl SessionError {
    /// A refusal with one reason.
    pub fn refused(reason: impl Into<String>) -> SessionError {
        SessionError::Refused(vec![reason.into()])
    }

    /// True when another write held the lock: worth another try.
    pub fn is_busy(&self) -> bool {
        matches!(self, SessionError::Intake(IntakeError::Busy(_)))
    }

    /// The refusal of a file of the tool that did not parse for the reason
    /// `why`: written by a newer version when it holds a field or a
    /// value this one does not know, else `damaged`.
    pub(crate) fn not_parsed(file: &str, why: &str, damaged: String) -> SessionError {
        SessionError::refused(if europenny_facts::is_newer_data(why) {
            europenny_facts::newer_version(file, why)
        } else {
            damaged
        })
    }
}

/// The error of reading `path`.
pub(crate) fn io_err(path: &std::path::Path) -> impl FnOnce(std::io::Error) -> SessionError {
    let path = europenny_intake::shown(path);
    move |source| SessionError::Io { path, source }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_stay_on_one_line() {
        let e = SessionError::Refused(vec!["a\nb".into(), "c".into()]);
        assert_eq!(e.to_string(), "refused, nothing was changed: a / b; c");
        assert_eq!(
            SessionError::refused("x").to_string(),
            "refused, nothing was changed: x"
        );
        let e = SessionError::Unreadable {
            session: "s1".into(),
            reason: "no user line".into(),
        };
        assert!(e.to_string().contains("stays in the queue"), "{e}");
        let e = io_err(std::path::Path::new("a\\b"))(std::io::Error::other("boom"));
        assert_eq!(e.to_string(), "cannot read a/b: boom");
        assert!(
            SessionError::DataNotFound("d".into())
                .to_string()
                .contains("d")
        );
    }
}
