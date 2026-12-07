//! Iterator arguments validated before reading next or closing the source.
#![no_std]

use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, Value};

/// The specified parameter identifies the failure without inspecting or
/// coercing the rejected argument.
pub enum Role {
    Predicate,
    Mapper,
    Procedure,
    Reducer,
}

impl Role {
    pub async fn read<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        argument: Value,
    ) -> Result<Callback, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Value::Object(id) = argument
            && heap.kind(id)?.is_callable()
        {
            return Ok(Callback::Callable(id));
        }
        let detail = match self {
            Self::Predicate => "predicate is not a function",
            Self::Mapper => "mapper is not a function",
            Self::Procedure => "procedure is not a function",
            Self::Reducer => "reducer is not a function",
        };
        let id = pin!(Diagnostic::Type(detail).create(host, budget, heap)).await?;
        Ok(Callback::Rejected(id))
    }
}

/// A rejected callback closes the iterator with this fresh error. Storage,
/// cancellation and quota errors always bypass guest close operations.
pub enum Callback {
    Callable(ObjectId),
    Rejected(ObjectId),
}

/// A nonnegative exact count or positive infinity. Only take and drop
/// truncate fractional arguments. Includes performs no argument coercion.
#[derive(Clone, Copy, Debug)]
pub struct Count(f64);

impl Count {
    /// Use only after `ToNumber` has completed.
    pub fn limit(number: f64) -> Result<Self, Diagnostic> {
        if number.is_nan() {
            return Err(Diagnostic::Range("limit must not be NaN"));
        }
        Self::from_number(number).ok_or(if number < 0.0 {
            Diagnostic::Range("limit must not be negative")
        } else {
            Diagnostic::Range("limit must be less than 2^53")
        })
    }

    pub fn skipped(value: Value) -> Result<Self, Diagnostic> {
        if matches!(value, Value::Undefined) {
            return Ok(Self(0.0));
        }
        if let Value::Number(n) = value
            && (n.is_infinite() || n % 1.0 == 0.0)
        {
            Self::from_number(n).ok_or(if n < 0.0 {
                Diagnostic::Range("skippedElements must not be negative")
            } else {
                Diagnostic::Range("skippedElements must be less than 2^53")
            })
        } else {
            Err(Diagnostic::Type(
                "skippedElements must be integral or infinite",
            ))
        }
    }

    fn from_number(n: f64) -> Option<Self> {
        if n == f64::INFINITY {
            Some(Self(n))
        } else {
            Some(Self(Length::from_index(n)?.number()))
        }
    }

    pub const fn number(self) -> f64 {
        self.0
    }
}

/// Buffer widths require an integral Number in the nonzero array length range.
pub enum Width {
    Chunk,
    Window,
}

impl Width {
    pub fn read(&self, value: Value) -> Result<NonZeroU32, Diagnostic> {
        if let Value::Number(n) = value
            && n.is_finite()
            && n % 1.0 == 0.0
        {
            jillclimb_length::array_length(n)
                .and_then(NonZeroU32::new)
                .ok_or(Diagnostic::Range(match self {
                    Self::Chunk => "chunkSize must be between 1 and 2^32-1 inclusive",
                    Self::Window => "windowSize must be between 1 and 2^32-1 inclusive",
                }))
        } else {
            Err(Diagnostic::Type(match self {
                Self::Chunk => "chunkSize is not an integral Number",
                Self::Window => "windowSize is not an integral Number",
            }))
        }
    }
}
