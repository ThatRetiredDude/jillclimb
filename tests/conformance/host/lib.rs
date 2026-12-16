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

pub use jillclimb_local_storage::{RealmSlot, implement_storage, storage};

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

/// Scored JavaScript uses the same catchable limits and string compilation
/// permission across hosts. Guest fuel and live storage are independent.
#[macro_export]
macro_rules! conformance_host {
    ($host:ty => $storage:path; $($extra:ident),+) => {
        impl jillclimb::StringCompilationHost for $host {
            type Compilation = $crate::ScriptGrant;

            fn string_compilation(&self) -> &Self::Compilation {
                Self::Compilation::select(true)
            }

            fn compilation_depth_limit(&self) -> Option<usize> {
                Some(8192)
            }
        }

        impl<C: Copy + Send> jillclimb::StackHost<C> for $host {
            type Callers = Self;

            fn frame_provider(&self) -> &Self::Callers {
                self
            }

            fn call_limit(&self) -> Option<usize> {
                Some(1024)
            }
        }

        impl jillclimb::BigIntHost for $host {
            const MAX_RESULT_LIMBS: usize = 1 << 27;
            $storage!(BigIntBuffer, bigint_buffer, u32);
        }

        impl jillclimb::JsonHost for $host {
            fn max_json_depth(&self) -> usize {
                1024
            }

            $storage!(JsonBuffer, json_buffer, jillclimb::JsonRecord);
        }

        $crate::implement_storage!(
            $host => $storage, <$crate::Local as jillclimb::BufferHost>::ADDRESSABLE_BYTES;
            scripts, callers, bigints, json, $($extra),+
        );
    };
}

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

/// Wall-clock supervision for one conformance request. Copies, including
/// those used by the fixture compiler, preserve the original start time.
/// This clock is private to the test host and grants no guest capabilities.
#[derive(Clone, Copy)]
pub struct Deadline {
    start: Instant,
    timeout: Duration,
}

impl Deadline {
    pub const TIMEOUT: Duration = jillclimb_request_limits::TIMEOUT;

    pub fn new(timeout: Duration) -> Self {
        Self {
            start: Instant::now(),
            timeout,
        }
    }

    /// Subordinate services start with only the unspent portion.
    pub fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.start.elapsed())
    }

    /// A late result cannot earn credit even if no cancellation was polled.
    pub fn expired(&self) -> bool {
        self.start.elapsed() >= self.timeout
    }
}

impl Default for Deadline {
    fn default() -> Self {
        Self::new(Self::TIMEOUT)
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
