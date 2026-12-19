use std::fs;
use std::path::Path;
use std::process::{self, Command};
use std::time::Duration;

const DEFAULT_MIN_FREE_MIB: u64 = 2048;

/// A spawn of `vm_stat` takes 3 to 40 ms on a loaded machine, and each miss asks before it
/// takes a slot. The processes of one store share one answer for this long.
const SHARED_ANSWER_AGE: Duration = Duration::from_millis(250);

/// Bytes that the system can hand out without paging: free, inactive, speculative and
/// purgeable pages. `None` when `vm_stat` is missing or prints text that does not parse.
/// An answer that another process wrote to `shared` less than `SHARED_ANSWER_AGE` ago is
/// used in place of a new `vm_stat` run.
pub(super) fn available_bytes(shared: &Path) -> Option<u64> {
    if let Some(bytes) = recent_answer(shared) {
        return Some(bytes);
    }
    let out = Command::new("vm_stat").output().ok()?;
    let bytes = parse_vm_stat(&String::from_utf8_lossy(&out.stdout))?;
    if !share_answer(shared, bytes) {
        super::trace::event(format_args!("memory answer not shared"));
    }
    Some(bytes)
}

fn recent_answer(shared: &Path) -> Option<u64> {
    let age = fs::metadata(shared).ok()?.modified().ok()?.elapsed().ok()?;
    if age > SHARED_ANSWER_AGE {
        return None;
    }
    fs::read_to_string(shared).ok()?.trim().parse().ok()
}

fn share_answer(shared: &Path, bytes: u64) -> bool {
    let tmp = shared.with_extension(format!("{}", process::id()));
    fs::write(&tmp, bytes.to_string())
        .and_then(|()| fs::rename(&tmp, shared))
        .is_ok()
}

pub(super) fn min_free_bytes() -> u64 {
    std::env::var("KILN_MIN_FREE_MB")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(DEFAULT_MIN_FREE_MIB)
        << 20
}

fn parse_vm_stat(text: &str) -> Option<u64> {
    let page_size: u64 = text
        .lines()
        .next()?
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |name: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(name))?;
        line.split(':')
            .nth(1)?
            .trim()
            .trim_end_matches('.')
            .parse()
            .ok()
    };
    let total = pages("Pages free")?
        + pages("Pages inactive")?
        + pages("Pages speculative").unwrap_or(0)
        + pages("Pages purgeable").unwrap_or(0);
    Some(total * page_size)
}

#[cfg(test)]
mod tests {
    use super::parse_vm_stat;

    const SAMPLE: &str = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
        Pages free:                               100.\n\
        Pages active:                             999.\n\
        Pages inactive:                            50.\n\
        Pages speculative:                         10.\n\
        Pages purgeable:                            5.\n";

    #[test]
    fn sums_reclaimable_pages_by_page_size() {
        assert_eq!(parse_vm_stat(SAMPLE), Some(165 * 16384));
    }

    #[test]
    fn unknown_text_gives_none() {
        assert_eq!(parse_vm_stat("nope"), None);
    }
}
