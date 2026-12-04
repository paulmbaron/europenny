//! Errors that stop the server. Tool failures are never errors of this type:
//! they become tool results flagged as errors.

/// Why the server could not start or stopped abnormally.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum McpError {
    /// The data folder does not exist or is not a folder.
    #[error("data folder not found: {0}")]
    DataFolder(std::path::PathBuf),
    /// The async runtime could not be built.
    #[error("cannot start the runtime: {0}")]
    Runtime(#[source] std::io::Error),
    /// The MCP session could not be set up (for example a broken initialize).
    #[error("MCP session failed: {0}")]
    Session(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_name_the_cause() {
        let e = McpError::DataFolder("x/y".into());
        assert_eq!(e.to_string(), "data folder not found: x/y");
        let e = McpError::Session("closed".into());
        assert!(e.to_string().contains("closed"));
        let e = McpError::Runtime(std::io::Error::other("boom"));
        assert!(e.to_string().contains("boom"));
    }
}
