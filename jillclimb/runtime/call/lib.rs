//! Invocation of a native built-in from an explicit interpreter frame.
#![no_std]

use core::{fmt, slice};

use jillclimb_intrinsic::Intrinsic;
use jillclimb_value::{ObjectId, PropertyKey, Value};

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

/// Only entry accepts arguments. A reply continues exactly the operation
/// saved by the built-in, without supplying a second argument window.
pub enum Request<'a, R> {
    Begin(Call<'a>),
    Resume(R, Result<Value, Value>),
}

/// A built-in may suspend to call guest code. Save `resume` on the metered
/// frame stack and resume it with a guest return or throw only.
#[derive(Clone, Copy, Debug)]
pub enum CallStep<R: Copy> {
    Complete(BuiltinStep),
    Call {
        callee: ObjectId,
        receiver: Value,
        args: Arguments,
        resume: R,
    },
    /// Stage arguments on the frame stack. A new target requests construction.
    Forward {
        callee: ObjectId,
        receiver: Value,
        new_target: Option<ObjectId>,
        args: Source,
        resume: R,
    },
}

impl<R: Copy> CallStep<R> {
    /// Embed a family-specific continuation in the interpreter's frame type.
    pub fn map_resume<T>(self, convert: impl FnOnce(R) -> T) -> CallStep<T>
    where
        T: Copy,
    {
        let Ok(step) =
            self.try_map_resume(|next| Ok::<T, core::convert::Infallible>(convert(next)));
        step
    }

    /// Acquire the owning state only for a call, never on a completed path.
    pub fn try_map_resume<T, E>(
        self,
        convert: impl FnOnce(R) -> Result<T, E>,
    ) -> Result<CallStep<T>, E>
    where
        T: Copy,
    {
        Ok(match self {
            Self::Complete(outcome) => CallStep::Complete(outcome),
            Self::Call {
                callee,
                receiver,
                args,
                resume,
            } => CallStep::Call {
                callee,
                receiver,
                args,
                resume: convert(resume)?,
            },
            Self::Forward {
                callee,
                receiver,
                new_target,
                args,
                resume,
            } => CallStep::Forward {
                callee,
                receiver,
                new_target,
                args,
                resume: convert(resume)?,
            },
        })
    }
}

/// A native call can request a metered register window after observable
/// size conversions. Further requests must increase its size. The VM
/// preserves both existing registers and the original invocation.
#[derive(Clone, Copy, Debug)]
pub enum WorkStep<R: Copy> {
    Run(CallStep<R>),
    /// Resume with undefined and the requested registers or propagate a
    /// terminal fault. Preparing registers does not invoke guest code.
    Prepare {
        slots: usize,
        resume: R,
    },
}

impl<R: Copy> WorkStep<R> {
    pub fn map_resume<T>(self, convert: impl FnOnce(R) -> T) -> WorkStep<T>
    where
        T: Copy,
    {
        let Ok(step) =
            self.try_map_resume(|next| Ok::<T, core::convert::Infallible>(convert(next)));
        step
    }

    pub fn try_map_resume<T, E>(
        self,
        convert: impl FnOnce(R) -> Result<T, E>,
    ) -> Result<WorkStep<T>, E>
    where
        T: Copy,
    {
        Ok(match self {
            Self::Run(step) => WorkStep::Run(step.try_map_resume(convert)?),
            Self::Prepare { slots, resume } => WorkStep::Prepare {
                slots,
                resume: convert(resume)?,
            },
        })
    }
}

/// Where to read arguments for a forwarded call or construction.
#[derive(Clone, Copy, Debug)]
pub enum Source {
    /// Drop this many arguments from the invoking frame, up to its length.
    Skip(usize),
    /// Read a checked subrange of the invoking frame's work registers.
    Registers {
        first: usize,
        count: usize,
    },
    /// Perform `CreateListFromArrayLike` after validating the target.
    ArrayLike(ObjectId),
    Values(Arguments),
    /// The internal query never enters a guest argument list or runs
    /// `ToPropertyKey` on a key that the caller already converted.
    Own(OwnQuery, ObjectId, PropertyKey),
}

/// Only a proxy invariant can require comparing a frozen data value.
#[derive(Clone, Copy, Debug)]
pub enum OwnQuery {
    Attributes,
    FixedValue,
}

/// Fixed argument lists for abstract operations such as invoking a getter,
/// a Promise executor or an array reduction callback.
#[derive(Clone, Copy, Debug)]
pub enum Arguments {
    None,
    One(Value),
    Two([Value; 2]),
    Three([Value; 3]),
    Four([Value; 4]),
}

impl AsRef<[Value]> for Arguments {
    fn as_ref(&self) -> &[Value] {
        match self {
            Self::None => &[],
            Self::One(value) => slice::from_ref(value),
            Self::Two(values) => values,
            Self::Three(values) => values,
            Self::Four(values) => values,
        }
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

/// Write a mapped continuation into the caller's result slot. Returning
/// unit from the poll avoids a separate temporary for each dispatch arm.
pub fn wrap<R, T, E>(
    step: impl Future<Output = Result<CallStep<R>, E>>,
    convert: impl FnOnce(R) -> T,
    output: &mut Result<CallStep<T>, E>,
) -> impl Future<Output = ()>
where
    R: Copy,
    T: Copy,
{
    map_into(step, |step| step.map_resume(convert), output)
}

/// Poll a call or work request without retaining space for a widened
/// continuation at each level of the native call stack.
pub async fn map_into<S, T, E>(
    step: impl Future<Output = Result<S, E>>,
    convert: impl FnOnce(S) -> T,
    output: &mut Result<T, E>,
) {
    finish(step.await, convert, output);
}

// In unoptimized builds the larger result temporary is needed only
// after the child's poll frame has returned.
fn finish<S, T, E>(result: Result<S, E>, convert: impl FnOnce(S) -> T, output: &mut Result<T, E>) {
    *output = match result {
        Ok(value) => Ok(convert(value)),
        Err(error) => Err(error),
    };
}
