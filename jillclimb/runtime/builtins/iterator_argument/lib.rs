//! Iterator arguments validated before reading next or closing the source.
#![no_std]

use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_iterator_state::Limit;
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
            Self::Predicate => "predicate must be a function",
            Self::Mapper => "mapper must be a function",
            Self::Procedure => "procedure must be a function",
            Self::Reducer => "reducer must be a function",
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

/// A protocol failure carries no rejected operand. Getter and method throws
/// retain their original values, including errors of the same class.
pub enum Rejection {
    Object,
    StringOrObject,
    Callable,
    Options,
    Mode,
    Padding,
    Next,
}

impl Rejection {
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let text = match self {
            Self::Object => "iterator requires an object",
            Self::StringOrObject => "iterator requires a string or object",
            Self::Callable => "iterator method must be a function",
            Self::Options => "options must be an object",
            Self::Mode => "invalid zip mode",
            Self::Padding => "invalid zip padding",
            Self::Next => "iterator.next(): expected an object",
        };
        pin!(Diagnostic::Type(text).create(host, budget, heap)).await
    }
}

/// A nonnegative exact count or positive infinity. Only take and drop
/// truncate fractional arguments. Includes performs no argument coercion.
#[derive(Clone, Copy, Debug)]
pub struct Count(Limit);

impl Count {
    /// Use only after `ToNumber` has completed.
    pub fn limit(number: f64) -> Result<Limit, Diagnostic<'static>> {
        if number.is_nan() {
            return Err(Diagnostic::Range("limit must not be NaN"));
        }
        Self::from_number(number).ok_or(if number < 0.0 {
            Diagnostic::Range("limit must not be negative")
        } else {
            Diagnostic::Range("finite limit must be less than 2^53")
        })
    }

    pub fn skipped(value: Value) -> Result<Self, Diagnostic<'static>> {
        if matches!(value, Value::Undefined) {
            return Ok(Self(Limit::ZERO));
        }
        if let Value::Number(n) = value
            && (n.is_infinite() || n % 1.0 == 0.0)
        {
            Self::from_number(n).map(Self).ok_or(if n < 0.0 {
                Diagnostic::Range("skippedElements must not be negative")
            } else {
                Diagnostic::Range("skippedElements must be below 2^53 or Infinity")
            })
        } else {
            Err(Diagnostic::Type(
                "skippedElements must be an integral Number or Infinity",
            ))
        }
    }

    fn from_number(n: f64) -> Option<Limit> {
        if n == f64::INFINITY {
            Some(Limit::INFINITY)
        } else {
            Length::from_index(n).map(Limit::finite)
        }
    }

    pub const fn number(self) -> f64 {
        self.0.number()
    }
}

/// Buffer widths require an integral Number in the nonzero array length range.
pub enum Width {
    Chunk,
    Window,
}

impl Width {
    pub fn read(&self, value: Value) -> Result<NonZeroU32, Diagnostic<'static>> {
        if let Value::Number(n) = value
            && n.is_finite()
            && n % 1.0 == 0.0
        {
            jillclimb_length::array_length(n)
                .and_then(NonZeroU32::new)
                .ok_or(Diagnostic::Range(match self {
                    Self::Chunk => "chunkSize must be between 1 and 2^32-1",
                    Self::Window => "windowSize must be between 1 and 2^32-1",
                }))
        } else {
            Err(Diagnostic::Type(match self {
                Self::Chunk => "chunkSize must be an integral Number",
                Self::Window => "windowSize must be an integral Number",
            }))
        }
    }
}
