//! A scope provider with no host services or execution policy.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use jillclimb_environment::{EnvironmentHost, EnvironmentSlot};

#[derive(Default)]
pub struct Scopes {
    deny: AtomicBool,
}

impl Scopes {
    pub fn deny(&self, deny: bool) {
        self.deny.store(deny, Relaxed);
    }
}

impl EnvironmentHost for Scopes {
    type Error = TryReserveError;
    type EnvironmentBuffer = Vec<EnvironmentSlot>;

    async fn environment_buffer(
        &self,
        count: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        // usize::MAX is a deterministic capacity overflow before allocation.
        let requested = if self.deny.load(Relaxed) {
            usize::MAX
        } else {
            count
        };
        let mut slots = Vec::new();
        slots.try_reserve_exact(requested)?;
        slots.resize(count, EnvironmentSlot::default());
        Ok(slots)
    }
}
