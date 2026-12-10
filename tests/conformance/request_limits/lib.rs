//! Shared bounds for upstream test hosts and the embedding protocol.
#![forbid(unsafe_code)]

use std::time::Duration;

/// Applies to each complete request, including compilation and job draining.
pub const TIMEOUT: Duration = Duration::from_hours(6);

/// The framed protocol accepts at most this many payload bytes.
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// A restarted worker keeps its original lane and advances past every
/// submitted request, including the one whose deadline expired.
pub fn ordinal(first: u64, stride: u64, completed: u64) -> Option<u64> {
    if first == 0 || first > stride {
        return None;
    }
    first.checked_add(stride.checked_mul(completed)?)
}
