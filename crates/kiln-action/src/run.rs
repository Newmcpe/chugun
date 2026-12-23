use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::thread;

use crate::coord::SlotHandover;

pub struct Run {
    pub code: Option<i32>,
    pub stdout: Option<Vec<u8>>,
    pub stderr: Option<Vec<u8>>,
}

/// Runs a tool and copies its output to ours while it runs, so the caller sees progress
/// messages at the same time as with the plain tool. The tool reads `stdin` as its standard input.
/// The tool inherits `handover` and keeps the slot behind it. The copy closes after the spawn.
///
/// # Errors
/// Returns an error when the tool cannot be started.
pub fn tee(
    program: &OsString,
    args: &[OsString],
    stdin: Stdio,
    handover: SlotHandover,
) -> io::Result<Run> {
    run(program, args, stdin, handover, Forward::Live)
}

/// Runs a tool like `tee` but forwards nothing. The caller decides what reaches the output.
///
/// # Errors
/// Returns an error when the tool cannot be started.
pub fn capture(
    program: &OsString,
    args: &[OsString],
    stdin: Stdio,
    handover: SlotHandover,
) -> io::Result<Run> {
    run(program, args, stdin, handover, Forward::Held)
}

/// Whether the output of the tool reaches the caller while the tool runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Forward {
    Live,
    Held,
}

fn run(
    program: &OsString,
    args: &[OsString],
    stdin: Stdio,
    handover: SlotHandover,
    forwarding: Forward,
) -> io::Result<Run> {
    let live = forwarding == Forward::Live;
    let mut child = Command::new(program)
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    drop(handover);
    crate::coord::trace::event(format_args!("spawn"));
    let out = child
        .stdout
        .take()
        .map(|s| thread::spawn(move || forward(s, live.then(io::stdout))));
    let err = child
        .stderr
        .take()
        .map(|s| thread::spawn(move || forward(s, live.then(io::stderr))));
    let status = child.wait()?;
    let collect = |h: Option<thread::JoinHandle<Option<Vec<u8>>>>| h?.join().ok()?;
    Ok(Run {
        code: status.code(),
        stdout: collect(out),
        stderr: collect(err),
    })
}

fn forward<W: Write>(mut from: impl Read, mut to: Option<W>) -> Option<Vec<u8>> {
    let mut seen = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = from.read(&mut buf).ok()?;
        if n == 0 {
            return Some(seen);
        }
        seen.extend_from_slice(&buf[..n]);
        if let Some(to) = to.as_mut() {
            // Best effort: a closed terminal must not lose the captured bytes.
            let _ = to.write_all(&buf[..n]).and_then(|()| to.flush());
        }
    }
}
