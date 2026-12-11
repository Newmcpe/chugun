use std::fs::File;
use std::time::Instant;

use super::stats::{Stat, Stats};
use super::{Coord, open_lock_file};
use crate::digest::K1;
use crate::error::{Context, Result};

/// The flight lock of one key. The holder is the only process that compiles the key.
pub struct Flight(File);

/// Proof of the exclusive flight lock. The lock ends on drop or on process death.
pub struct Owner {
    _file: File,
}

pub enum Claim {
    Owner(Owner),
    Busy(Flight),
}

/// A shared lock that marks a process as interested in a key.
pub struct Interest {
    _file: File,
}

pub enum Resolved {
    Hit,
    Compile(Owner),
}

impl Coord {
    /// # Errors
    /// Returns an error when the lock file cannot be opened.
    pub fn flight(&self, k1: &K1) -> Result<Flight> {
        open_lock_file(&self.key_file("flight", k1, "lock")).map(Flight)
    }

    /// # Errors
    /// Returns an error when the lock file cannot be opened or locked.
    pub fn interest(&self, k1: &K1) -> Result<Interest> {
        let file = open_lock_file(&self.key_file("flight", k1, "interest"))?;
        file.lock_shared().context("interest lock")?;
        Ok(Interest { _file: file })
    }
}

impl Flight {
    /// # Errors
    /// Returns an error when the lock call fails for a reason other than a busy lock.
    pub fn claim(self) -> Result<Claim> {
        match self.0.try_lock() {
            Ok(()) => Ok(Claim::Owner(Owner { _file: self.0 })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(Claim::Busy(self)),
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
    if lookup()? {
        return Ok(Resolved::Hit);
    }
    let mut flight = flight;
    loop {
        match flight.claim()? {
            Claim::Owner(owner) => {
                return Ok(if lookup()? {
                    Resolved::Hit
                } else {
                    Resolved::Compile(owner)
                });
            }
            Claim::Busy(busy) => {
                let start = Instant::now();
                flight = busy.wait()?;
                stats.add(Stat::FlightWait(start.elapsed()));
                if lookup()? {
                    return Ok(Resolved::Hit);
                }
            }
        }
    }
}
