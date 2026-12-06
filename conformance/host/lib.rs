//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::sync::Mutex;
use std::task::{Context, Poll, Waker};

use jillclimb::{Host, Lock};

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
        impl jillclimb::PatternHost for $host {
            $storage!(PatternBuffer, regexp_pattern, jillclimb::PatternSlot);
        }

        impl jillclimb::MatchHost for $host {
            $storage!(MatchBuffer, regexp_match, jillclimb::MatchFrame);
        }

        impl jillclimb::ParseHost for $host {
            $storage!(ParseNodes, parse_nodes, jillclimb::Node);
            $storage!(ParseFrames, parse_frames, jillclimb::ParseFrame);
        }

        impl jillclimb::LowerHost for $host {
            $storage!(LowerFrames, lower_frames, jillclimb::LowerFrame);
        }

        impl jillclimb::DynamicHost for $host {
            $storage!(SourceBuffer, source_buffer, u8);
        }

        impl jillclimb::CodeHost for $host {
            $storage!(BytecodeBuffer, bytecode_buffer, u8);
            $storage!(
                VerificationSlots,
                verification_slots,
                jillclimb::VerificationSlot
            );
        }

        impl jillclimb::HeapHost for $host {
            $storage!(HeapSlots, heap_slots, jillclimb::HeapSlot);
            $storage!(StringUnits, string_units, u16);
        }

        impl jillclimb::BufferHost for $host {
            $(const ADDRESSABLE_BYTES: usize = $addressable;)?
            $storage!(BufferBytes, buffer_bytes, u8);
            $storage!(
                BufferSlots,
                buffer_slots,
                jillclimb::BufferSlot<Self::BufferBytes>
            );
        }

        impl jillclimb::BigIntHost for $host {
            $storage!(BigIntBuffer, bigint_buffer, u32);
        }

        impl jillclimb::CollectionHost for $host {
            $storage!(
                CollectionBuffer,
                collection_buffer,
                jillclimb::CollectionSlot
            );
        }

        impl jillclimb::EnvironmentHost for $host {
            $storage!(
                EnvironmentBuffer,
                environment_buffer,
                jillclimb::EnvironmentSlot
            );
        }

        impl jillclimb::ProgramHost for $host {
            $storage!(
                ProgramBuffer,
                program_buffer,
                jillclimb::ProgramSlot<Self::BytecodeBuffer>
            );
        }

        impl jillclimb::JobHost for $host {
            $storage!(JobBuffer, job_buffer, jillclimb::JobSlot);
        }

        impl jillclimb::JsonHost for $host {
            $storage!(JsonBuffer, json_buffer, jillclimb::JsonRecord);
        }

        impl<C> jillclimb::FrameHost<C> for $host
        where
            C: Copy + Send,
        {
            $storage!(Frames, frames, jillclimb::Frame<C>);
            $storage!(Registers, registers, jillclimb::Value);
        }

        impl<C> jillclimb::SuspensionHost<C> for $host
        where
            C: Copy + Send,
        {
            $storage!(
                Suspensions,
                suspensions,
                jillclimb::SuspensionSlot<C, Self::Registers>
            );
        }

        impl jillclimb::Runtime for $host {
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

impl jillclimb::ExtensionHost for Local {}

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

/// Drive a computation whose host services promise immediate completion.
///
/// # Panics
/// Panics if the immediate-completion contract is violated.
pub fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected suspension with local host"),
    }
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
