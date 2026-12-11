use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

/// Appends one line per wrapper decision. Logging never fails the build.
pub struct Log {
    path: Option<PathBuf>,
}

impl Log {
    #[must_use]
    pub fn new(store_root: Option<&std::path::Path>) -> Self {
        let off = std::env::var("KILN_LOG").is_ok_and(|v| v == "off");
        let path = std::env::var_os("KILN_LOG_FILE")
            .map(PathBuf::from)
            .or_else(|| store_root.map(|r| r.join("kiln.log")));
        Self {
            path: path.filter(|_| !off),
        }
    }

    pub fn event(&self, event: &str, crate_name: &str, detail: &str) {
        let Some(path) = &self.path else {
            return;
        };
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let detail = detail.replace('\n', " ");
        let line = format!(
            "{ms} pid={} {event} crate={crate_name} {detail}\n",
            process::id()
        );
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
