//! Immediately ready, fallible storage for tests of individual built-ins.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::{BufferHost, BufferSlot};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_collection::{CollectionHost, CollectionSlot};
use jillclimb_environment::{EnvironmentAccess, EnvironmentHost, EnvironmentSlot};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_jobs::{JobHost, JobSlot};
use jillclimb_json_builtin::{JsonHost, JsonRecord};
use jillclimb_policy::Host;
use jillclimb_regexp_exec::{MatchFrame, MatchHost};
use jillclimb_regexp_host::{PatternHost, PatternSlot};
use jillclimb_value::Value;

pub struct Local;

impl jillclimb_clock::ClockHost<TryReserveError> for Local {
    type Clock = jillclimb_clock::NoClock<TryReserveError>;

    fn clock(&self) -> &Self::Clock {
        &Self::Clock::DENIED
    }
}

impl jillclimb_entropy::EntropyHost<TryReserveError> for Local {
    type Entropy = jillclimb_entropy::NoEntropy<TryReserveError>;

    fn entropy(&self) -> &Self::Entropy {
        &Self::Entropy::DENIED
    }
}

impl Host for Local {
    type Error = TryReserveError;

    fn cancelled(&self) -> bool {
        false
    }
}

impl EnvironmentAccess for Local {
    type EnvironmentError = <Self as Host>::Error;
    type EnvironmentStorage = Self;

    fn environment_provider(&self) -> &Self::EnvironmentStorage {
        self
    }
}

impl EnvironmentHost for Local {
    type Error = <Self as Host>::Error;
    type EnvironmentBuffer = Vec<EnvironmentSlot>;

    async fn environment_buffer(
        &self,
        count: usize,
    ) -> Result<Self::EnvironmentBuffer, Self::Error> {
        slots(count)
    }
}

impl HeapHost for Local {
    type HeapSlots = Vec<HeapSlot>;
    type StringUnits = Vec<u16>;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        slots(count)
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        slots(count)
    }
}

impl JobHost for Local {
    type RequestOwner = jillclimb_heap::RequestOwner;
    type JobBuffer = Vec<JobSlot>;

    fn request_arenas() -> &'static jillclimb_jobs::RequestArenas {
        static ARENAS: jillclimb_jobs::RequestArenas = jillclimb_jobs::RequestArenas::new();
        &ARENAS
    }

    async fn job_buffer(&self, count: usize) -> Result<Self::JobBuffer, Self::Error> {
        slots(count)
    }
}

impl BigIntHost for Local {
    type BigIntBuffer = Vec<u32>;

    async fn bigint_buffer(&self, words: usize) -> Result<Self::BigIntBuffer, Self::Error> {
        slots(words)
    }
}

impl CollectionHost for Local {
    type Error = TryReserveError;
    type CollectionBuffer = Vec<CollectionSlot>;

    async fn collection_buffer(&self, count: usize) -> Result<Self::CollectionBuffer, Self::Error> {
        slots(count)
    }
}

impl BufferHost for Local {
    type BufferBytes = Vec<u8>;
    type BufferSlots = Vec<BufferSlot<Self::BufferBytes>>;

    async fn buffer_bytes(&self, count: usize) -> Result<Self::BufferBytes, Self::Error> {
        slots(count)
    }

    async fn buffer_slots(&self, count: usize) -> Result<Self::BufferSlots, Self::Error> {
        slots(count)
    }
}

impl JsonHost for Local {
    type JsonBuffer = Vec<JsonRecord>;

    async fn json_buffer(&self, count: usize) -> Result<Self::JsonBuffer, Self::Error> {
        slots(count)
    }
}

impl PatternHost for Local {
    type Error = <Self as Host>::Error;
    type PatternBuffer = Vec<PatternSlot>;

    async fn regexp_pattern(&self, count: usize) -> Result<Self::PatternBuffer, Self::Error> {
        slots(count)
    }
}

impl MatchHost for Local {
    type Error = <Self as Host>::Error;
    type MatchBuffer = Vec<MatchFrame>;

    async fn regexp_match(&self, count: usize) -> Result<Self::MatchBuffer, Self::Error> {
        slots(count)
    }
}

fn slots<T>(count: usize) -> Result<Vec<T>, TryReserveError>
where
    T: Default,
{
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(count)?;
    buffer.resize_with(count, T::default);
    Ok(buffer)
}

/// Poll an operation backed only by immediately ready test services.
///
/// # Panics
///
/// Panics if the future suspends.
pub fn ready<F>(future: F) -> F::Output
where
    F: Future,
{
    let Poll::Ready(value) = pin!(future).poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("test host unexpectedly suspended");
    };
    value
}

/// Check the brand and original prototype of an already materialized error.
///
/// # Panics
///
/// Panics unless the completion throws the required intrinsic error.
#[track_caller]
pub fn assert_intrinsic_error(heap: &Heap<Local>, step: BuiltinStep, kind: ErrorKind) {
    let BuiltinStep::Throw(Value::Object(id)) = step else {
        panic!("expected a thrown {kind}, got {step:?}")
    };
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Error);
    assert_eq!(
        heap.prototype(id).unwrap(),
        Some(heap.intrinsic(kind.prototype()).unwrap())
    );
}
