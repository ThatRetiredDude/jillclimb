//! Invocation of a native built-in from an explicit interpreter frame.
#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

use intrinsic::Intrinsic;
use value::{ObjectId, Value};

/// Already evaluated guest arguments. Absence of a new target means [[Call]].
#[derive(Clone, Copy, Debug)]
pub struct Call<'a> {
    pub receiver: Value,
    pub new_target: Option<ObjectId>,
    pub args: &'a [Value],
}

impl Call<'_> {
    /// Arguments omitted by the caller have the value `undefined`.
    pub fn arg(self, index: usize) -> Value {
        self.args.get(index).copied().unwrap_or(Value::Undefined)
    }
}

/// Guest outcomes only. Terminal faults are propagated outside this type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BuiltinStep {
    Return(Value),
    Throw(Value),
    /// The interpreter must create a fresh exception using the original prototype.
    Error(ErrorKind),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ErrorKind {
    Error,
    Eval,
    Range,
    Reference,
    Syntax,
    Type,
    Uri,
}

impl ErrorKind {
    pub const fn prototype(self) -> Intrinsic {
        match self {
            Self::Error => Intrinsic::ErrorPrototype,
            Self::Eval => Intrinsic::EvalErrorPrototype,
            Self::Range => Intrinsic::RangeErrorPrototype,
            Self::Reference => Intrinsic::ReferenceErrorPrototype,
            Self::Syntax => Intrinsic::SyntaxErrorPrototype,
            Self::Type => Intrinsic::TypeErrorPrototype,
            Self::Uri => Intrinsic::UriErrorPrototype,
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Error => "Error",
            Self::Eval => "EvalError",
            Self::Range => "RangeError",
            Self::Reference => "ReferenceError",
            Self::Syntax => "SyntaxError",
            Self::Type => "TypeError",
            Self::Uri => "URIError",
        })
    }
}

impl core::error::Error for ErrorKind {}
