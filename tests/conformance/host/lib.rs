//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering, Ordering::SeqCst,
};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use jillclimb::{Host, Policy};

pub use jillclimb_local_storage::{RealmFuel, RealmSlot, implement_storage, storage};

// Keep immutable choices and distinct provider types. A check must select
// the live provider even if a previously selected provider still grants.
macro_rules! grant {
    ($name:ident, $permission:ident) => {
        pub struct $name(bool);

        impl $name {
            pub const fn select(allowed: bool) -> &'static Self {
                if allowed { &Self(true) } else { &Self(false) }
            }
        }

        impl jillclimb::$permission for $name {
            fn granted(&self) -> bool {
                self.0
            }
        }
    };
}

/// Scored JavaScript allows string compilation and uses the interpreter's
/// representation bounds for calls, generated code, JSON and `BigInt` results.
#[macro_export]
macro_rules! conformance_host {
    ($host:ty => $storage:path; $($extra:ident),+) => {
        impl jillclimb::StringCompilationHost for $host {
            type Compilation = $crate::ScriptGrant;

            fn string_compilation(&self) -> &Self::Compilation {
                Self::Compilation::select(true)
            }
        }

        $crate::implement_storage!(
            $host => $storage, <$crate::Local as jillclimb::BufferHost>::ADDRESSABLE_BYTES;
            scripts, $($extra),+
        );
    };
}

/// Permission for new and restored realms. Changing it never affects a live realm.
#[derive(Default)]
pub struct Imports(AtomicBool);

impl Imports {
    pub const fn new(granted: bool) -> Self {
        Self(AtomicBool::new(granted))
    }

    pub fn set(&self, granted: bool) {
        self.0.store(granted, Ordering::SeqCst);
    }
}

impl jillclimb::ImportPermission for Imports {
    fn granted(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Fixed permission for hosts that unconditionally accept import requests.
pub struct AllowImports;

impl jillclimb::ImportPermission for AllowImports {
    fn granted(&self) -> bool {
        true
    }
}

grant!(ChildGrant, SecondaryRealmPermission);
grant!(ScriptGrant, StringCompilationPermission);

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

/// Deterministic per-request entropy, starting with a fresh zero seed.
#[derive(Default)]
pub struct SplitMix64(AtomicU64);

impl jillclimb::Entropy for SplitMix64 {
    type Error = TryReserveError;

    async fn random_bits(&self) -> Result<Option<u64>, Self::Error> {
        const STEP: u64 = 0x9e37_79b9_7f4a_7c15;
        let previous = self.0.fetch_add(STEP, Ordering::Relaxed);
        let mut bits = previous.wrapping_add(STEP);
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Ok(Some(bits ^ (bits >> 31)))
    }
}

/// Scored requests have no interpreter deadline. A guest timer or an
/// explicit test can set one, shared by all copies including fixture compilers.
#[derive(Clone, Copy, Default)]
pub struct Deadline(Option<Instant>);

impl Deadline {
    pub fn new(timeout: Duration) -> Self {
        // A deadline beyond the clock's range cannot expire.
        Self(Instant::now().checked_add(timeout))
    }

    pub fn earlier(self, other: Self) -> Self {
        match (self.0, other.0) {
            (Some(a), Some(b)) => Self(Some(a.min(b))),
            _ => Self(self.0.or(other.0)),
        }
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.0
            .map(|at| at.saturating_duration_since(Instant::now()))
    }

    /// A late result cannot earn credit even if no cancellation was polled.
    pub fn expired(&self) -> bool {
        self.0.is_some_and(|at| Instant::now() >= at)
    }
}

impl Host for Deadline {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        self.expired()
    }
}

implement_storage!(@code Deadline => implement_storage);
implement_storage!(@parse Deadline => implement_storage);

/// A host for bounded, deterministic tests. Its storage requests complete
/// immediately and each allocation is owned exclusively by the interpreter.
pub struct Local;

impl jillclimb::StringCompilationHost for Local {
    type Compilation = ScriptGrant;

    fn string_compilation(&self) -> &Self::Compilation {
        Self::Compilation::select(true)
    }
}

impl Host for Local {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::ExtensionHost for Local {}

implement_storage!(Local; scripts);

/// Test time comes only from explicit updates. The default is denial.
#[derive(Default)]
pub struct ManualClock(Mutex<Option<i64>>);

impl ManualClock {
    /// Set the time returned by subsequent clock reads.
    ///
    /// # Panics
    /// Panics if the test clock's mutex is poisoned.
    pub fn set(&self, millis: i64) {
        *self.0.lock().unwrap() = Some(millis);
    }
}

impl jillclimb::Clock for ManualClock {
    type Error = TryReserveError;

    async fn utc_millis(&self) -> Result<Option<i64>, Self::Error> {
        Ok(*self.0.lock().unwrap())
    }
}

/// Own only the temporary UTF-16 units and parse records of JSON modules.
pub struct JsonScratch;

impl jillclimb::JsonModuleStorage for JsonScratch {
    type Error = TryReserveError;
    implement_storage!(Units, json_module_units, u16);
    implement_storage!(Records, json_module_records, jillclimb::JsonModuleSlot);
}

/// Observe notifications issued to an executor by a suspended operation.
#[derive(Default)]
pub struct Wakes(pub AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, SeqCst);
    }
}

/// Upstream runs have no optional guest quotas. Supervise the workers
/// externally and grant each realm only the services it needs.
pub fn conformance_policy() -> Policy {
    Policy::permissive()
}

/// Drive a computation whose host services promise immediate completion.
///
/// # Panics
/// Panics if the immediate-completion contract is violated.
pub fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    match poll(pin!(future)) {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected suspension with local host"),
    }
}

/// Poll once with the local executor. Pass a pinned borrow to retain
/// a parked task, or transfer ownership to cancel it on suspension.
pub fn poll<F>(future: F) -> Poll<F::Output>
where
    F: Future,
{
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}
