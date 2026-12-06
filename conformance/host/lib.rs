//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb::{
    CodeHost, Cursor, EnvironmentHost, EnvironmentSlot, Frame, FrameHost, HeapHost, HeapSlot, Host,
    JsonHost, JsonRecord, LowerFrame, LowerHost, Node, ParseFrame, ParseHost, Runtime, Value,
};

/// A host for bounded, deterministic tests. Its storage requests complete
/// immediately and each allocation is owned exclusively by the interpreter.
pub struct Local;

impl Host for Local {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb::PatternHost for Local {
    type PatternBuffer = Vec<jillclimb::PatternSlot>;

    async fn regexp_pattern(&self, slots: usize) -> Result<Self::PatternBuffer, Self::Error> {
        storage(slots)
    }
}

impl ParseHost for Local {
    type ParseNodes = Vec<Node>;
    type ParseFrames = Vec<ParseFrame>;

    async fn parse_nodes(&self, slots: usize) -> Result<Self::ParseNodes, Self::Error> {
        storage(slots)
    }

    async fn parse_frames(&self, slots: usize) -> Result<Self::ParseFrames, Self::Error> {
        storage(slots)
    }
}

impl LowerHost for Local {
    type LowerFrames = Vec<LowerFrame>;

    async fn lower_frames(&self, slots: usize) -> Result<Self::LowerFrames, Self::Error> {
        storage(slots)
    }
}

impl CodeHost for Local {
    type BytecodeBuffer = Vec<u8>;

    async fn bytecode_buffer(&self, bytes: usize) -> Result<Self::BytecodeBuffer, Self::Error> {
        storage(bytes)
    }
}

impl HeapHost for Local {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        storage(count)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        storage(count)
    }
}

impl EnvironmentHost for Local {
    type EnvironmentBuffer = Vec<EnvironmentSlot>;

    async fn environment_buffer(
        &self,
        slots: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        storage(slots)
    }
}

impl JsonHost for Local {
    type JsonBuffer = Vec<JsonRecord>;

    async fn json_buffer(&self, slots: usize) -> Result<Self::JsonBuffer, Self::Error> {
        storage(slots)
    }
}

impl Runtime for Local {
    type Lock<T> = Cell<Option<T>>;
}

impl FrameHost<Cursor> for Local {
    type Registers = Vec<Value>;
    type Frames = Vec<Frame<Cursor>>;

    async fn frames(&self, slots: usize) -> Result<Self::Frames, Self::Error> {
        storage(slots)
    }

    async fn registers(&self, slots: usize) -> Result<Self::Registers, Self::Error> {
        storage(slots)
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

fn storage<T>(length: usize) -> Result<Vec<T>, TryReserveError>
where
    T: Default,
{
    let mut slots = Vec::new();
    slots.try_reserve_exact(length)?;
    slots.resize_with(length, T::default);
    Ok(slots)
}
