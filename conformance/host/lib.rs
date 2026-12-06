//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb::Host;

/// Share fallible, exclusively owned storage between test hosts. Each host
/// provides its own capabilities and cancellation policy.
#[macro_export]
macro_rules! implement_storage {
    ($host:ty) => {
        impl jillclimb::PatternHost for $host {
            $crate::implement_storage!(PatternBuffer, regexp_pattern, jillclimb::PatternSlot);
        }

        impl jillclimb::MatchHost for $host {
            $crate::implement_storage!(MatchBuffer, regexp_match, jillclimb::MatchFrame);
        }

        impl jillclimb::ParseHost for $host {
            $crate::implement_storage!(ParseNodes, parse_nodes, jillclimb::Node);
            $crate::implement_storage!(ParseFrames, parse_frames, jillclimb::ParseFrame);
        }

        impl jillclimb::LowerHost for $host {
            $crate::implement_storage!(LowerFrames, lower_frames, jillclimb::LowerFrame);
        }

        impl jillclimb::DynamicHost for $host {
            $crate::implement_storage!(SourceBuffer, source_buffer, u8);
        }

        impl jillclimb::CodeHost for $host {
            $crate::implement_storage!(BytecodeBuffer, bytecode_buffer, u8);
            $crate::implement_storage!(
                VerificationSlots,
                verification_slots,
                jillclimb::VerificationSlot
            );
        }

        impl jillclimb::HeapHost for $host {
            $crate::implement_storage!(HeapSlots, heap_slots, jillclimb::HeapSlot);
            $crate::implement_storage!(StringUnits, string_units, u16);
        }

        impl jillclimb::BufferHost for $host {
            $crate::implement_storage!(BufferBytes, buffer_bytes, u8);
            $crate::implement_storage!(
                BufferSlots,
                buffer_slots,
                jillclimb::BufferSlot<Self::BufferBytes>
            );
        }

        impl jillclimb::BigIntHost for $host {
            $crate::implement_storage!(BigIntBuffer, bigint_buffer, u32);
        }

        impl jillclimb::CollectionHost for $host {
            $crate::implement_storage!(
                CollectionBuffer,
                collection_buffer,
                jillclimb::CollectionSlot
            );
        }

        impl jillclimb::EnvironmentHost for $host {
            $crate::implement_storage!(
                EnvironmentBuffer,
                environment_buffer,
                jillclimb::EnvironmentSlot
            );
        }

        impl jillclimb::ProgramHost for $host {
            $crate::implement_storage!(
                ProgramBuffer,
                program_buffer,
                jillclimb::ProgramSlot<Self::BytecodeBuffer>
            );
        }

        impl jillclimb::JobHost for $host {
            $crate::implement_storage!(JobBuffer, job_buffer, jillclimb::JobSlot);
        }

        impl jillclimb::JsonHost for $host {
            $crate::implement_storage!(JsonBuffer, json_buffer, jillclimb::JsonRecord);
        }

        impl<C> jillclimb::FrameHost<C> for $host
        where
            C: Copy,
        {
            $crate::implement_storage!(Frames, frames, jillclimb::Frame<C>);
            $crate::implement_storage!(Registers, registers, jillclimb::Value);
        }

        impl<C: Copy> jillclimb::SuspensionHost<C> for $host {
            $crate::implement_storage!(
                Suspensions,
                suspensions,
                jillclimb::SuspensionSlot<C, Self::Registers>
            );
        }

        impl jillclimb::Runtime for $host {
            type Lock<T> = std::cell::Cell<Option<T>>;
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
