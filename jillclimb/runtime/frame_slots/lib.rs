//! Elide the stack and register providers from native dispatch. Only the
//! stack lends relocatable slots, together with disjoint scratch registers.
#![no_std]

use core::num::NonZeroU64;
use core::ops::Range;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jillclimb_value::Value;

/// A native continuation may outlive the borrow of its argument slice.
/// A live stack frame can lend the slots again after a guest call.
#[derive(Clone, Copy)]
pub struct ArgumentSlots<'a> {
    call: CallId,
    values: &'a [Value],
}

impl<'a> ArgumentSlots<'a> {
    /// A direct caller holds this borrow across guest execution.
    pub fn borrow(values: &'a [Value]) -> Option<Self> {
        Some(Self {
            call: CallId::new()?,
            values,
        })
    }

    pub const fn values(self) -> &'a [Value] {
        self.values
    }

    /// Remember the issuing activation and the admitted extent.
    pub const fn window(self) -> Saved<usize> {
        Saved {
            call: self.call,
            state: self.values.len(),
        }
    }

    /// Check the actual borrow while it is still live. The stack may
    /// relocate the window or recycle its address after this handoff.
    pub fn park<T>(self, args: &[Value], state: T) -> Option<Saved<T>> {
        core::ptr::eq(self.values, args).then_some(Saved {
            call: self.call,
            state,
        })
    }
}

/// A call identity, not a slice address or a frame depth, survives growth
/// and calls back into the engine. Tail replacement issues a new identity.
#[derive(Clone, Copy, Debug)]
pub struct Saved<T> {
    call: CallId,
    state: T,
}

impl<T> Saved<T> {
    pub const fn state(&self) -> &T {
        &self.state
    }

    pub fn enter(self, slots: ArgumentSlots<'_>) -> Option<(T, &[Value])> {
        (self.call == slots.call).then_some((self.state, slots.values))
    }
}

/// Even at the same depth the host may return a former caller with
/// a smaller window. Only the child of this suspension may restore it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallId(NonZeroU64);

impl CallId {
    pub fn new() -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(u64::MAX);
        let n = NEXT
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()?;
        Some(Self(NonZeroU64::new(n)?))
    }
}

pub fn split(
    call: CallId,
    slots: &mut [Value],
    arguments: Range<usize>,
    registers: Range<usize>,
) -> Option<(ArgumentSlots<'_>, &mut [Value])> {
    let (earlier, registers) = slots
        .get_mut(..registers.end)?
        .split_at_mut_checked(registers.start)?;
    Some((
        ArgumentSlots {
            call,
            values: earlier.get(arguments)?,
        },
        registers,
    ))
}
