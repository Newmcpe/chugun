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
        for path in scripts_in(command) {
            if !found.contains(&path) {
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

/// A path may hold spaces, and `ps` does not quote them, so each run of tokens is a candidate.
fn scripts_in(command: &str) -> Vec<PathBuf> {
    const MAX_TOKENS: usize = 48;
    let tokens: Vec<&str> = command
        .split_whitespace()
        .skip(1)
        .take(MAX_TOKENS)
        .collect();
    let mut out = Vec::new();
    for start in 0..tokens.len() {
        for end in start + 1..=tokens.len() {
            if let Some(path) = script(&tokens[start..end].join(" ")) {
                out.push(path);
                break;
            }
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::scripts_in;

    #[test]
    fn a_script_path_with_spaces_is_found_and_a_plain_file_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("a b").join("c d");
        std::fs::create_dir_all(&spaced).unwrap();
        let script = spaced.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let plain = spaced.join("data.txt");
        std::fs::write(&plain, "x\n").unwrap();
        let command = format!("/bin/bash {} --flag {}", script.display(), plain.display());
        assert_eq!(scripts_in(&command), vec![script.canonicalize().unwrap()]);
    }
}
