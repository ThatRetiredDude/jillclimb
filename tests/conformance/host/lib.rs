//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use jillclimb_interpreter::{FuelLock, FuelState, Host, Limit, Lock, Policy, Resource};

/// Share fallible, exclusively owned storage between test hosts. Each host
/// provides its own capabilities and cancellation policy. The optional
/// `Host => storage` form calls a supplied macro with the associated buffer
/// name, request name and element type for every storage purpose.
#[macro_export]
macro_rules! implement_storage {
    ($host:ty) => {
        // The Vec allocator in these tests uses no high-address mmap hint.
        // Linux x86-64 therefore retains its 47-bit userspace window even
        // with five-level paging (docs.kernel.org/arch/x86/x86_64/5level-paging.html).
        $crate::implement_storage!($host => $crate::implement_storage,
            if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
                (1usize << 47) - 1
            } else {
                usize::MAX
            }
        );
    };

    ($host:ty => $storage:path $(, $addressable:expr)?) => {
        impl jillclimb_interpreter::PatternHost for $host {
            $storage!(PatternBuffer, regexp_pattern, jillclimb_interpreter::PatternSlot);
        }

        impl jillclimb_interpreter::MatchHost for $host {
            $storage!(MatchBuffer, regexp_match, jillclimb_interpreter::MatchFrame);
        }

        impl jillclimb_interpreter::ParseHost for $host {
            $storage!(ParseNodes, parse_nodes, jillclimb_interpreter::Node);
            $storage!(ParseFrames, parse_frames, jillclimb_interpreter::ParseFrame);
        }

        impl jillclimb_interpreter::LowerHost for $host {
            $storage!(LowerFrames, lower_frames, jillclimb_interpreter::LowerFrame);
        }

        impl jillclimb_interpreter::DynamicHost for $host {
            $storage!(SourceBuffer, source_buffer, u8);
        }

        impl jillclimb_interpreter::CodeHost for $host {
            $storage!(BytecodeBuffer, bytecode_buffer, u8);
            $storage!(
                VerificationSlots,
                verification_slots,
                jillclimb_interpreter::VerificationSlot
            );
        }

        impl jillclimb_interpreter::HeapHost for $host {
            $storage!(HeapSlots, heap_slots, jillclimb_interpreter::HeapSlot);
            $storage!(StringUnits, string_units, u16);
        }

        impl jillclimb_interpreter::BufferHost for $host {
            $(const ADDRESSABLE_BYTES: usize = $addressable;)?
            $storage!(BufferBytes, buffer_bytes, u8);
            $storage!(
                BufferSlots,
                buffer_slots,
                jillclimb_interpreter::BufferSlot<Self::BufferBytes>
            );
        }

        impl jillclimb_interpreter::BigIntHost for $host {
            $storage!(BigIntBuffer, bigint_buffer, u32);
        }

        impl jillclimb_interpreter::CollectionHost for $host {
            $storage!(
                CollectionBuffer,
                collection_buffer,
                jillclimb_interpreter::CollectionSlot
            );
        }

        impl jillclimb_interpreter::EnvironmentHost for $host {
            $storage!(
                EnvironmentBuffer,
                environment_buffer,
                jillclimb_interpreter::EnvironmentSlot
            );
        }

        impl jillclimb_interpreter::ProgramHost for $host {
            $storage!(
                ProgramBuffer,
                program_buffer,
                jillclimb_interpreter::ProgramSlot<Self::BytecodeBuffer>
            );
        }

        impl jillclimb_interpreter::JobHost for $host {
            $storage!(JobBuffer, job_buffer, jillclimb_interpreter::JobSlot);
        }

        impl jillclimb_interpreter::JsonHost for $host {
            $storage!(JsonBuffer, json_buffer, jillclimb_interpreter::JsonRecord);
        }

        impl<C> jillclimb_interpreter::FrameHost<C> for $host
        where
            C: Copy + Send,
        {
            $storage!(Frames, frames, jillclimb_interpreter::Frame<C>);
            $storage!(Registers, registers, jillclimb_interpreter::Value);
        }

        impl<C> jillclimb_interpreter::SuspensionHost<C> for $host
        where
            C: Copy + Send,
        {
            $storage!(
                Suspensions,
                suspensions,
                jillclimb_interpreter::SuspensionSlot<C, Self::Registers>
            );
        }

        impl jillclimb_interpreter::Runtime for $host {
            type Lock<T: Send> = $crate::RealmSlot<T>;
        }
    };

    ($buffer:ident, $request:ident, $element:ty) => {
        type $buffer = Vec<$element>;

        async fn $request(&self, count: usize) -> Result<Self::$buffer, Self::Error> {
            $crate::storage(count)
        }
    };
}

/// A host for bounded, deterministic tests. Its storage requests complete
/// immediately and each allocation is owned exclusively by the interpreter.
pub struct Local;

impl Host for Local {
    type Error = TryReserveError;

    fn allow_string_compilation(&self) -> bool {
        true
    }

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_interpreter::ExtensionHost for Local {}

implement_storage!(Local);

/// Lock only long enough to move state out or back. Callbacks and suspended
/// evaluations leave the slot empty so re-entry returns Busy on any thread.
pub struct RealmSlot<T>(Mutex<Option<T>>);

impl<T> Lock<T> for RealmSlot<T> {
    fn occupied(value: T) -> Self {
        Self(Mutex::new(Some(value)))
    }

    fn acquire(&self) -> Option<T> {
        self.0.lock().expect("poisoned realm slot").take()
    }

    fn release(&self, value: T) {
        let previous = self.0.lock().expect("poisoned realm slot").replace(value);
        assert!(previous.is_none(), "realm slot already occupied");
    }
}

impl FuelLock for RealmSlot<FuelState> {
    fn new(state: FuelState) -> Self {
        Self::occupied(state)
    }

    fn with<T>(&self, edit: impl FnOnce(&mut FuelState) -> T) -> T {
        let mut slot = self.0.lock().expect("poisoned fuel slot");
        edit(slot.as_mut().expect("missing fuel slot"))
    }
}

/// Observe notifications issued to an executor by a suspended operation.
#[derive(Default)]
pub struct Wakes(pub AtomicUsize);

impl Wake for Wakes {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, SeqCst);
    }
}

/// Let public suites finish long-running assertions while keeping the default
/// memory, compilation and other limits. Bazel bounds test duration.
pub fn conformance_policy() -> Policy {
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Unlimited);
    policy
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

/// Allocate exactly the requested number of initialized slots in test hosts.
pub fn storage<T>(length: usize) -> Result<Vec<T>, TryReserveError>
where
    T: Default,
{
    let mut slots = Vec::new();
    slots.try_reserve_exact(length)?;
    slots.resize_with(length, T::default);
    Ok(slots)
}
