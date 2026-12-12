use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

/// Interpreter scripts in the command lines of the ancestors of this process. The policy check
/// of a fenced exec looks up such a script, and a fence that does not grant it kills each exec.
#[must_use]
pub fn ancestor_scripts() -> Vec<PathBuf> {
    let Ok(out) = Command::new("/bin/ps")
        .args(["-ax", "-o", "pid=,ppid=,command="])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<(u32, u32, &str)> = text
        .lines()
        .filter_map(|l| {
            let (child, rest) = l.trim_start().split_once(' ')?;
            let (parent, command) = rest.trim_start().split_once(' ')?;
            Some((child.parse().ok()?, parent.parse().ok()?, command))
        })
        .collect();
    let mut found = Vec::new();
    let mut current = std::process::id();
    for _ in 0..64 {
        let Some(&(_, parent, command)) = rows.iter().find(|r| r.0 == current) else {
            break;
        };
        for token in command.split_whitespace().skip(1) {
            if let Some(path) = script(token)
                && !found.contains(&path)
            {
                found.push(path);
            }
        }
        if parent <= 1 {
            break;
        }
        current = parent;
    }
    found
}

fn script(token: &str) -> Option<PathBuf> {
    if token.starts_with('-') {
        return None;
    }
    let path = fs::canonicalize(token).ok()?;
    let mut head = [0u8; 2];
    fs::File::open(&path).ok()?.read_exact(&mut head).ok()?;
    (head == *b"#!").then_some(path)
}
