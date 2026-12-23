pub mod allowlist;
pub mod manifest;
pub mod reach;
pub mod scan;

use std::fmt;

/// Why kiln does not accept a proc macro. The text goes to the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(String);

impl Refused {
    fn new(why: impl Into<String>) -> Self {
        Self(why.into())
    }

    /// Reads back the text of an earlier answer.
    #[must_use]
    pub fn from_memo(why: &str) -> Self {
        Self::new(why)
    }
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}
