//! Garbage collector for the kiln store: it deletes superseded and expired records, then the
//! blobs that no record names.

mod cli;
mod collect;
mod plan;
mod report;
mod size;

#[cfg(test)]
mod proofs;

pub use cli::main;
pub use collect::{Options, collect};
pub use plan::{
    HIT_MARGIN, Holder, Inputs, LastUse, ROOT_TTL, Reason, evict, expired, plan, rooted,
};
pub use report::Report;
