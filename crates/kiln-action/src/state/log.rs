use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::fallback::Fallback;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    Hit,
    MissPublished,
    MissUnpublished,
    MissFailed,
    MissError,
    Passthrough,
    Fallback,
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::MissPublished => "miss-published",
            Self::MissUnpublished => "miss-unpublished",
            Self::MissFailed => "miss-failed",
            Self::MissError => "miss-error",
            Self::Passthrough => "passthrough",
            Self::Fallback => "fallback",
        }
    }
}

/// Appends one line per wrapper decision. Logging never fails the build.
pub struct Log {
    path: Option<PathBuf>,
    store_root: Option<PathBuf>,
}

impl Log {
    #[must_use]
    pub fn new(store_root: Option<&Path>) -> Self {
        let off = std::env::var("KILN_LOG").is_ok_and(|v| v == "off");
        let path = std::env::var_os("KILN_LOG_FILE")
            .map(PathBuf::from)
            .or_else(|| store_root.map(|r| r.join("kiln.log")));
        Self {
            path: path.filter(|_| !off),
            store_root: store_root.map(Path::to_path_buf),
        }
    }

    pub fn event(&self, event: Event, label: &str, detail: &dyn fmt::Display) {
        let Some(path) = &self.path else {
            return;
        };
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let detail = detail.to_string().replace('\n', " ");
        let line = format!(
            "{ms} pid={} {} crate={label} {detail}\n",
            process::id(),
            event.name()
        );
        append(path, &line);
    }

    /// Logs the fallback and counts its reason. The counter file has one reason per line,
    /// so concurrent processes can append without a lock.
    pub fn fallback(&self, label: &str, why: &Fallback) {
        let event = if why.is_internal() {
            Event::Fallback
        } else {
            Event::Passthrough
        };
        self.event(event, label, &format_args!("reason={} {why}", why.key()));
        if let Some(root) = &self.store_root {
            let dir = root.join("stats");
            if fs::create_dir_all(&dir).is_ok() {
                append(&dir.join("fallbacks"), &format!("{}\n", why.key()));
            }
        }
    }
}

fn append(path: &Path, line: &str) {
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = file.write_all(line.as_bytes());
    }
}
