use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;

const SIGKILL: i32 = 9;
const SANDBOX_EXEC_FAILED: [i32; 2] = [65, 71];

pub struct Spawn<'a> {
    pub profile: Option<&'a str>,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub env: &'a [(OsString, OsString)],
    pub cwd: &'a Path,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Exited {
        code: i32,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    /// The process died of SIGKILL. A fenced run reads this as a denial.
    Killed,
    /// `sandbox-exec` itself failed, so the program never ran.
    Unavailable(String),
}

/// Runs the program with a cleared environment, fenced when a profile is given.
///
/// # Errors
/// Returns an error when `sandbox-exec` or the program cannot be started.
pub fn run(spawn: &Spawn<'_>) -> std::io::Result<Outcome> {
    let mut cmd = match spawn.profile {
        Some(profile) => {
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-p").arg(profile).arg(spawn.program);
            c
        }
        None => Command::new(spawn.program),
    };
    let out = cmd
        .args(spawn.args)
        .env_clear()
        .envs(spawn.env.iter().map(|(k, v)| (k, v)))
        .current_dir(spawn.cwd)
        .stdin(std::process::Stdio::null())
        .output()?;
    if let Some(signal) = out.status.signal() {
        return Ok(if signal == SIGKILL {
            Outcome::Killed
        } else {
            Outcome::Exited {
                code: 128 + signal,
                stdout: out.stdout,
                stderr: out.stderr,
            }
        });
    }
    let code = out.status.code().unwrap_or(1);
    if spawn.profile.is_some()
        && SANDBOX_EXEC_FAILED.contains(&code)
        && out.stderr.starts_with(b"sandbox-exec:")
    {
        return Ok(Outcome::Unavailable(
            String::from_utf8_lossy(&out.stderr).into_owned(),
        ));
    }
    Ok(Outcome::Exited {
        code,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}
