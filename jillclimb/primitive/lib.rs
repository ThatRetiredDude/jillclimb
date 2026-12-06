//! Resumable `ToPrimitive` and `OrdinaryToPrimitive`.
#![no_std]
#![forbid(unsafe_code)]

use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use heap::{Heap, HeapHost};
use intrinsic::WellKnownSymbol;
use policy::{Budget, Fault, Resource};
use property::Kind;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// The absent preferred type is observable as "default" by an exotic hook.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hint {
    Default,
    Number,
    String,
}

impl Hint {
    const fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Number => "number",
            Self::String => "string",
        }
    }

    const fn ordinary(self) -> Method {
        match self {
            Self::Default | Self::Number => Method::ValueOfFirst,
            Self::String => Method::ToStringFirst,
        }
    }
}

/// Stored in a guest frame while the getter or conversion method executes.
/// No descriptor or heap borrow survives the callback.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    object: ObjectId,
    method: Method,
    after: After,
}

#[derive(Clone, Copy, Debug)]
enum After {
    Getter,
    Invocation,
}

#[derive(Clone, Copy, Debug)]
enum Method {
    Exotic(Hint),
    ValueOfFirst,
    ToStringFirst,
    ValueOfLast,
    ToStringLast,
}

impl Method {
    fn key<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<Option<PropertyKey>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name = match self {
            Self::Exotic(_) => {
                let symbol = heap.well_known(WellKnownSymbol::ToPrimitive)?;
                return Ok(Some(PropertyKey::Symbol(symbol)));
            }
            Self::ValueOfFirst | Self::ValueOfLast => {
                heap.find(host, budget, &b"valueOf".map(u16::from))?
            }
            Self::ToStringFirst | Self::ToStringLast => {
                heap.find(host, budget, &b"toString".map(u16::from))?
            }
        };
        Ok(name.map(PropertyKey::String))
    }

    const fn fallback(self) -> Option<Self> {
        match self {
            Self::ValueOfFirst => Some(Self::ToStringLast),
            Self::ToStringFirst => Some(Self::ValueOfLast),
            Self::Exotic(_) | Self::ValueOfLast | Self::ToStringLast => None,
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    hint: Hint,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let Value::Object(object) = value else {
        return Ok(CallStep::Complete(BuiltinStep::Return(value)));
    };
    advance(host, budget, heap, object, Method::Exotic(hint), None).await
}

/// Bypass the exotic hook. A missing hint uses number order.
pub async fn ordinary<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    hint: Hint,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    advance(host, budget, heap, object, hint.ordinary(), None).await
}

/// Only guest completions can resume a conversion. Terminal failures
/// propagate directly through the VM.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    let (method, got) = match resume.after {
        After::Getter => (resume.method, Some(value)),
        After::Invocation => {
            if !matches!(value, Value::Object(_)) {
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            }
            let Some(next) = resume.method.fallback() else {
                return Ok(TYPE_ERROR);
            };
            (next, None)
        }
    };
    advance(host, budget, heap, resume.object, method, got).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    mut method: Method,
    mut got: Option<Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let value = if let Some(value) = got.take() {
            value
        } else if let Some(key) = method.key(host, budget, heap)?
            && let Some(descriptor) = heap.lookup(host, budget, object, key)?
        {
            match descriptor.kind {
                Kind::Data { value, .. } => value,
                Kind::Accessor { get: None, .. } => Value::Undefined,
                Kind::Accessor {
                    get: Some(callee), ..
                } => {
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(object),
                        args: Arguments::None,
                        resume: Resume {
                            object,
                            method,
                            after: After::Getter,
                        },
                    });
                }
            }
        } else {
            Value::Undefined
        };
        if let Value::Object(callee) = value
            && heap.kind(callee)?.is_callable()
        {
            let args = if let Method::Exotic(hint) = method {
                heap.reserve(host, budget, 1, hint.name().len()).await?;
                let name = heap.intern_str(host, budget, hint.name())?;
                Arguments::One(Value::String(name))
            } else {
                Arguments::None
            };
            return Ok(CallStep::Call {
                callee,
                receiver: Value::Object(object),
                args,
                resume: Resume {
                    object,
                    method,
                    after: After::Invocation,
                },
            });
        }
        // GetMethod rejects non-callable values except null and undefined.
        // OrdinaryToPrimitive skips any non-callable property.
        if let Method::Exotic(hint) = method {
            if !matches!(value, Value::Null | Value::Undefined) {
                return Ok(TYPE_ERROR);
            }
            method = hint.ordinary();
        } else if let Some(next) = method.fallback() {
            method = next;
        } else {
            return Ok(TYPE_ERROR);
        }
    }
}
