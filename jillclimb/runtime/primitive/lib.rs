//! Resumable `ToPrimitive` and `OrdinaryToPrimitive`.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
pub struct Resume(PendingGetter<Conversion>);

/// A property read and its subsequent primitive conversion share one heap
/// proof. The caller's cast travels beside the conversion's stage.
#[derive(Clone, Copy, Debug)]
pub struct Read<T>(PendingGetter<Progress<T>>);

#[derive(Clone, Copy, Debug)]
enum Progress<T> {
    Getter(T),
    Convert(ObjectId, Method, After, T),
}

impl<T> Read<T> {
    pub fn getter<H>(heap: &mut Heap<H>, cast: T) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.suspend_getter(Progress::Getter(cast)).map(Self)
    }
    pub fn convert<H>(heap: &mut Heap<H>, cast: T, resume: Resume) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Conversion {
            object,
            method,
            after,
        } = resume.0.enter(heap)?;
        heap.suspend_getter(Progress::Convert(object, method, after, cast))
            .map(Self)
    }
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.owner().enter(heap)
    }
    pub fn enter<H>(self, heap: &mut Heap<H>) -> Result<(T, Option<Resume>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0.enter(heap)? {
            Progress::Getter(cast) => Ok((cast, None)),
            Progress::Convert(object, method, after, cast) => {
                let resume = heap.suspend_getter(Conversion {
                    object,
                    method,
                    after,
                })?;
                Ok((cast, Some(Resume(resume))))
            }
        }
    }
}

impl Resume {
    /// Outer methods must check a thrown reply even if they skip conversion.
    pub fn check_heap<H>(self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.0.enter(heap).map(|_| ())
    }
}

#[derive(Clone, Copy, Debug)]
struct Conversion {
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
    async fn get<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let name: &[u16] = match self {
            Self::Exotic(_) => {
                let symbol = heap.well_known(WellKnownSymbol::ToPrimitive)?;
                return jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    object,
                    PropertyKey::Symbol(symbol),
                    Value::Object(object),
                );
            }
            Self::ValueOfFirst | Self::ValueOfLast => &b"valueOf".map(u16::from),
            Self::ToStringFirst | Self::ToStringLast => &b"toString".map(u16::from),
        };
        pin!(jillclimb_proxy_trap::read_named(
            host, budget, heap, object, name
        ))
        .await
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
    heap.check_payer(budget)?;
    let method = Method::Exotic(hint);
    pin!(advance(host, budget, heap, object, method, None)).await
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
    heap.check_payer(budget)?;
    let method = hint.ordinary();
    pin!(advance(host, budget, heap, object, method, None)).await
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
    let resume = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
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
    pin!(advance(host, budget, heap, resume.object, method, got)).await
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
        budget.charge_fuel(host, 1).await?;
        let value = if let Some(value) = got.take() {
            value
        } else {
            let step = pin!(method.get(host, budget, heap, object)).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return step.try_map_resume(|()| {
                    heap.suspend_getter(Conversion {
                        object,
                        method,
                        after: After::Getter,
                    })
                    .map(Resume)
                });
            };
            value
        };
        if let Value::Object(callee) = value
            && heap.kind(callee)?.is_callable()
        {
            let args = if let Method::Exotic(hint) = method {
                pin!(heap.reserve(host, budget, 1, hint.name().len())).await?;
                let name = heap.intern_str(host, budget, hint.name())?;
                Arguments::One(Value::String(name))
            } else {
                Arguments::None
            };
            return Ok(CallStep::Call {
                callee,
                receiver: Value::Object(object),
                args,
                resume: Resume(heap.suspend_getter(Conversion {
                    object,
                    method,
                    after: After::Invocation,
                })?),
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
