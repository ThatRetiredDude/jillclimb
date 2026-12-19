//! Iterator arguments validated before reading next or closing the source.
#![no_std]

use core::convert::Infallible;
use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_coerce::Text;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_iterator_state::Limit;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Resource};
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

/// Only a protocol check may supply a reason. Getter and method throws
/// retain their original values, including errors of the same class.
pub enum Rejection {
    Object(Value),
    StringOrObject(Value),
    Callable(Value),
    Options,
    Mode(Value),
    Padding(Value),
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
        // Room for the longest well-known symbol, primitive Number or
        // short option word and the longest reason. No guest heap view
        // survives a reservation.
        let mut bytes = [0; 80];
        let text = self.message(host, budget, heap, &mut bytes)?;
        pin!(Diagnostic::Type(text).create(host, budget, heap)).await
    }

    fn message<'a, H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        bytes: &'a mut [u8],
    ) -> Result<&'a str, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (value, suffix) = match self {
            Self::Object(value) => (value, " is not an object"),
            Self::StringOrObject(value) => (value, " is not a string or an object"),
            Self::Callable(value) => (value, " is not a function"),
            Self::Options => return Ok("options must be an object"),
            Self::Mode(value) => (value, " is not a valid zip mode"),
            Self::Padding(value) => (value, " is not valid padding for zip"),
            Self::Next => return Ok("iterator.next(): expected an object"),
        };
        budget.charge(host, Resource::Fuel, 1)?;
        heap.check_value(value)?;
        let spelling;
        let subject = match value {
            Value::Object(_) => Subject::Name("object"),
            Value::BigInt(_) => Subject::Name("bigint"),
            Value::Symbol(id) => {
                let mut label = Subject::Name("symbol");
                for &symbol in WellKnownSymbol::ALL {
                    budget.charge(host, Resource::Fuel, 1)?;
                    if heap.well_known(symbol)? == id {
                        label = Subject::Symbol(symbol);
                        break;
                    }
                }
                label
            }
            Value::String(id) => {
                let units = heap.string(id)?;
                if matches!(self, Self::Mode(_))
                    && !units.is_empty()
                    && units.len() <= Text::INLINE_UNITS
                    && units
                        .iter()
                        .all(|&c| u8::try_from(c).is_ok_and(|b| b.is_ascii_alphabetic()))
                {
                    Subject::Units(units)
                } else {
                    Subject::Name("string")
                }
            }
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => {
                spelling = Text::converted::<Infallible>(value).map_err(Fault::widen)?;
                Subject::Units(spelling.inline().ok_or(Fault::InvalidState)?)
            }
        };
        subject.render(bytes, suffix).map_err(Fault::widen)
    }
}

/// No guest properties or conversion hooks, private symbol descriptions
/// or arbitrary string contents. Only short alphabetic mode names are echoed.
enum Subject<'a> {
    Name(&'static str),
    Symbol(WellKnownSymbol),
    Units(&'a [u16]),
}

impl Subject<'_> {
    fn render<'a>(self, bytes: &'a mut [u8], suffix: &str) -> Result<&'a str, Fault<Infallible>> {
        let mut out = bytes.iter_mut();
        let words = match self {
            Self::Name(name) => [name, "", ""],
            Self::Symbol(symbol) => ["Symbol(", symbol.description(), ")"],
            Self::Units(units) => {
                for &unit in units {
                    let byte = u8::try_from(unit).map_err(|_| Fault::InvalidState)?;
                    *out.next().ok_or(Fault::Capacity)? = byte;
                }
                ["", "", ""]
            }
        };
        for word in words.into_iter().chain([suffix]) {
            for byte in word.bytes() {
                *out.next().ok_or(Fault::Capacity)? = byte;
            }
        }
        let spare = out.len();
        let len = bytes.len().checked_sub(spare).ok_or(Fault::Overflow)?;
        core::str::from_utf8(bytes.get(..len).ok_or(Fault::Capacity)?)
            .map_err(|_| Fault::InvalidState)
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
