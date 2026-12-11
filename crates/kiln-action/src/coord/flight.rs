use std::fs::File;
use std::process::Stdio;
use std::time::Instant;

use super::stats::{Stat, Stats};
use super::{Coord, open_lock_file, trace};
use crate::digest::K1;
use crate::error::{Context, Result};

/// The flight lock of one key. The holder is the only process that compiles the key.
pub struct Flight(File, File);

/// Proof of the exclusive flight lock. The lock ends on drop or on process death.
pub struct Owner {
    _file: File,
    live: File,
}

pub enum Claim {
    Owner(Owner),
    Busy(Flight),
}

/// A shared lock that marks a process as interested in a key.
pub struct Interest {
    _file: File,
}

impl Owner {
    /// Standard input for the compile. The child holds the live lock through it, so the
    /// lock outlives a wrapper that dies while rustc runs.
    ///
    /// # Errors
    /// Returns an error when the descriptor cannot be duplicated.
    pub fn child_stdin(&self) -> Result<Stdio> {
        self.live.try_clone().map(Stdio::from).context("live lock")
    }

    fn await_orphans(&self, stats: &Stats) -> Result<()> {
        match self.live.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                let start = Instant::now();
                self.live.lock().context("live lock")?;
                stats.add(Stat::OrphanWait(start.elapsed()));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e).context("live lock"),
        }
        trace::event(format_args!("live"));
        Ok(())
    }
}

pub enum Resolved {
    Hit,
    Compile(Owner),
}

impl Coord {
    /// # Errors
    /// Returns an error when the lock file cannot be opened.
    pub fn flight(&self, k1: &K1) -> Result<Flight> {
        let lock = open_lock_file(&self.key_file("flight", k1, "lock"))?;
        let live = open_lock_file(&self.key_file("flight", k1, "live"))?;
        Ok(Flight(lock, live))
    }

    /// # Errors
    /// Returns an error when the lock file cannot be opened or locked.
    pub fn interest(&self, k1: &K1) -> Result<Interest> {
        let file = open_lock_file(&self.key_file("flight", k1, "interest"))?;
        file.lock_shared().context("interest lock")?;
        trace::event(format_args!("interest"));
        Ok(Interest { _file: file })
    }
}

impl Flight {
    /// # Errors
    /// Returns an error when the lock call fails for a reason other than a busy lock.
    pub fn claim(self) -> Result<Claim> {
        match self.0.try_lock() {
            Ok(()) => {
                trace::event(format_args!("claim won"));
                Ok(Claim::Owner(Owner {
                    _file: self.0,
                    live: self.1,
                }))
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                trace::event(format_args!("claim busy"));
                Ok(Claim::Busy(self))
            }
            Err(std::fs::TryLockError::Error(e)) => Err(e).context("flight lock"),
        }
    }

    /// Blocks until the owner releases the lock, then releases the shared lock at once.
    ///
    /// # Errors
    /// Returns an error when the lock call fails.
    pub fn wait(self) -> Result<Self> {
        self.0.lock_shared().context("flight wait")?;
        self.0.unlock().context("flight unlock")?;
        trace::event(format_args!("woke"));
        Ok(self)
    }
}

/// Probe steps 2 to 4 of the coordinator protocol. `lookup` returns true on a hit.
/// A caller that gets `Compile` holds the flight lock and has seen a miss after it won.
///
/// # Errors
/// Returns an error when a lock call or the lookup fails.
pub fn resolve(
    flight: Flight,
    stats: &Stats,
    lookup: &mut dyn FnMut() -> Result<bool>,
) -> Result<Resolved> {
    if traced(lookup, "lookup")? {
        return Ok(Resolved::Hit);
    }
    let mut flight = flight;
    loop {
        match flight.claim()? {
            Claim::Owner(owner) => {
                if traced(lookup, "recheck")? {
                    drop(owner);
                    trace::event(format_args!("release"));
                    return Ok(Resolved::Hit);
                }
                owner.await_orphans(stats)?;
                return Ok(Resolved::Compile(owner));
            }
            Claim::Busy(busy) => {
                let start = Instant::now();
                flight = busy.wait()?;
                stats.add(Stat::FlightWait(start.elapsed()));
                if traced(lookup, "lookup")? {
                    return Ok(Resolved::Hit);
                }
            }
        }
    }
}

fn traced(lookup: &mut dyn FnMut() -> Result<bool>, step: &str) -> Result<bool> {
    let hit = lookup()?;
    trace::event(format_args!("{step} {}", if hit { "hit" } else { "miss" }));
    Ok(hit)
}
