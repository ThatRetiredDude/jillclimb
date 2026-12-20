//! A deterministic clock with a configurable starting time.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicI64, Ordering};

/// Each ordinary request advances one virtual millisecond per read.
#[derive(Default)]
pub struct TickClock(AtomicI64);

impl TickClock {
    pub fn new(millis: i64) -> Self {
        Self(AtomicI64::new(millis))
    }
}

impl jillclimb::Clock for TickClock {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        Ok(self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |millis| {
                millis.checked_add(1)
            })
            .ok())
    }
}
