use std::fmt;
use std::io;
use std::path::PathBuf;

/// A failure that stops an operation. Problems with single records are
/// [`LoadWarning`](super::LoadWarning)s instead.
#[derive(Debug)]
pub enum WorkspaceError {
    /// No `deepsec.config.*` and no `.deepsec/` workspace in the start
    /// directory or any directory above it.
    NotFound { start: PathBuf },
    /// A project id that deepsec would reject (`assertSafeSegment` and the
    /// id pattern `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`).
    InvalidProjectId { id: String },
    /// A directory that exists but cannot be read.
    Io {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    },
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkspaceError::NotFound { start } => write!(
                f,
                "no deepsec workspace found from {}: no deepsec.config.{{ts,mjs,js,cjs}} and no .deepsec/ workspace in it or any parent",
                start.display()
            ),
            WorkspaceError::InvalidProjectId { id } => {
                write!(f, "invalid deepsec project id {id:?}")
            }
            WorkspaceError::Io {
                operation,
                path,
                source,
            } => write!(f, "{operation} {}: {source}", path.display()),
        }
    }
}

impl std::error::Error for WorkspaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WorkspaceError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
