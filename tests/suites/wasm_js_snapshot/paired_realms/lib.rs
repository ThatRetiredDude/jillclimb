//! Authentic JS halves shared by the restore-only and paired resume tests.
#![forbid(unsafe_code)]

use jillclimb::{Budget, Checkpoint, Policy, Resource};
use jillclimb_host::Local;
use jillclimb_snapshot_examples::{Encoding, Input};

pub const PAIR_8: FrozenRealm = FrozenRealm {
    bytes: include_bytes!("realm-35-pair-8.varint"),
    extent: 416_852,
    fuel: 426_125,
    memory: 1_246_763,
};

pub const PAIR_9: FrozenRealm = FrozenRealm {
    bytes: include_bytes!("realm-36-pair-9.varint"),
    extent: 401_393,
    fuel: 426_125,
    memory: 1_246_433,
};

pub const PAIR_10: FrozenRealm = FrozenRealm {
    bytes: include_bytes!("realm-36-pair-10.varint"),
    extent: 403_144,
    fuel: 430_570,
    memory: 1_248_250,
};

pub const RESAVED_9: FrozenRealm = FrozenRealm {
    bytes: include_bytes!("realm-36-resaved-9.varint"),
    ..PAIR_9
};

/// Header and complete record stream from one JS writer.
pub struct FrozenRealm {
    bytes: &'static [u8],
    extent: usize,
    pub fuel: usize,
    memory: usize,
}

impl FrozenRealm {
    /// Open a fresh reader with the original writer’s resource ledger.
    ///
    /// # Panics
    ///
    /// Panics if the frozen header is internally inconsistent.
    pub fn open(&self) -> (jillclimb::StoredCheckpoint, Input<'static>) {
        let mut budget = Budget::new(&Policy::permissive());
        budget.spend(&Local, Resource::Fuel, self.fuel).unwrap();
        budget
            .spend(&Local, Resource::MemoryBytes, self.memory)
            .unwrap();
        let checkpoint = Checkpoint::from_trusted_parts(&Local, &budget, self.extent).unwrap();
        (checkpoint, Input::new(Encoding::Varint, self.bytes))
    }
}
