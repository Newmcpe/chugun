use std::process;
use std::thread;
use std::time::{Duration, Instant};

use super::slots::{SlotGuard, SlotHandover, slot_count};
use super::stats::{Stat, Stats};
use super::{Coord, memory, trace};
use crate::error::Result;

const SLOT_POLL: Duration = Duration::from_millis(20);
const MEMORY_POLL: Duration = Duration::from_millis(500);

/// A compile slot. The slot ends on drop or on process death.
pub struct Admitted {
    slot: SlotGuard,
}

impl Admitted {
    /// # Errors
    /// Returns an error when the descriptor cannot be prepared for a child.
    pub fn handover(&self) -> Result<SlotHandover> {
        self.slot.handover()
    }
}

/// Waits until free memory is above the floor, then takes a slot.
///
/// The memory wait ends when no other compile holds a slot, because only a finishing
/// compile of kiln can return memory. Without this rule the wait could last forever.
///
/// # Errors
/// Returns an error when a slot lock call fails.
pub fn admit(coord: &Coord, stats: &Stats) -> Result<Admitted> {
    let slots = coord.slots(slot_count());
    let start = process::id() as usize;
    let floor = memory::min_free_bytes();
    let memory_wait = Instant::now();
    let mut memory_waited = false;
    while memory::available_bytes().is_some_and(|free| free < floor) && slots.busy()? > 0 {
        memory_waited = true;
        thread::sleep(MEMORY_POLL);
    }
    if memory_waited {
        stats.add(Stat::MemoryWait(memory_wait.elapsed()));
    }
    trace::event(format_args!("mem {}", slots.count()));
    let slot_wait = Instant::now();
    let mut slot_waited = false;
    loop {
        if let Some(slot) = slots.try_acquire(start)? {
            if slot_waited {
                stats.add(Stat::SlotWait(slot_wait.elapsed()));
            }
            trace::event(format_args!("slot"));
            return Ok(Admitted { slot });
        }
        slot_waited = true;
        thread::sleep(SLOT_POLL);
    }
}
