use std::sync::OnceLock;

#[cfg(not(target_os = "linux"))]
use crate::profile::SYSCTL_ALLOWED;

#[cfg(not(target_os = "linux"))]
/// The OS build. A name that is constant for one build is keyed through it.
const EMPTY_ALLOWED: &str = "kern.bootargs";

#[cfg(not(target_os = "linux"))]
const OS_BUILD: &str = "kern.osversion";

#[cfg(not(target_os = "linux"))]
fn names() -> impl Iterator<Item = &'static str> {
    SYSCTL_ALLOWED.iter().copied().chain([OS_BUILD])
}

#[cfg(not(target_os = "linux"))]
fn parse(text: &str) -> Option<Vec<(String, String)>> {
    let found: Vec<(&str, &str)> = text.lines().filter_map(|l| l.split_once(": ")).collect();
    let mut values = Vec::new();
    for n in names() {
        let (_, value) = found.iter().find(|(k, _)| *k == n)?;
        if value.is_empty() && n != EMPTY_ALLOWED {
            return None;
        }
        values.push((n.to_owned(), (*value).to_owned()));
    }
    values.sort();
    Some(values)
}

/// The value of each allowed `sysctl` name and of the OS build, in name order. The key holds
/// these values, so a test can read the allowed names and still not see an input that the key
/// lacks. Returns `None` when a value cannot be read, because a missing value is an unkeyed input.
#[must_use]
pub fn values() -> Option<&'static [(String, String)]> {
    static VALUES: OnceLock<Option<Vec<(String, String)>>> = OnceLock::new();
    VALUES.get_or_init(read).as_deref()
}

#[cfg(not(target_os = "linux"))]
fn read() -> Option<Vec<(String, String)>> {
    let out = std::process::Command::new("/usr/sbin/sysctl")
        .args(names())
        .output()
        .ok()?;
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// The `uname` fields from `/proc/sys/kernel` and the CPUs that this process may use. A test
/// on Linux has no `sysctl` names to read, so these stand for the OS build and `hw.ncpu`.
#[cfg(target_os = "linux")]
fn read() -> Option<Vec<(String, String)>> {
    let mut values = Vec::new();
    for name in ["osrelease", "ostype", "version"] {
        let text = std::fs::read_to_string(format!("/proc/sys/kernel/{name}")).ok()?;
        values.push((format!("kernel.{name}"), text.trim().to_owned()));
    }
    let cpus = std::thread::available_parallelism().ok()?;
    values.push(("hw.ncpu".to_owned(), cpus.to_string()));
    values.sort();
    Some(values)
}

#[cfg(all(test, not(target_os = "linux")))]
mod tests {
    use super::{names, parse, values};

    #[test]
    fn each_allowed_name_and_the_os_build_have_a_value_in_the_key() {
        let v = values().unwrap();
        for n in names() {
            assert!(v.iter().any(|(k, _)| k == n), "{n}");
        }
        assert!(
            v.iter()
                .any(|(k, x)| k == "hw.ncpu" && x.parse::<u32>().is_ok_and(|n| n > 0))
        );
    }

    #[test]
    fn a_missing_value_gives_no_key() {
        let all = names().collect::<Vec<_>>().join(": 1\n") + ": 1\n";
        assert!(parse(&all).is_some());
        assert!(parse(&all.replace("hw.ncpu: 1\n", "")).is_none());
        assert!(parse(&all.replace("hw.ncpu: 1\n", "hw.ncpu: \n")).is_none());
    }
}
