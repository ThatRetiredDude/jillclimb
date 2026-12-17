//! Object extensibility and ECMA-262 integrity levels.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, Integrity};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::Array;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{AttributeKind, Change, Partial};
use jillclimb_proxy_trap::reflect;
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));
const FALSE: CallStep<Resume> = Complete(Return(Value::Boolean(false)));

#[derive(Clone, Copy, Debug)]
pub enum Request {
    IsExtensible,
    Prevent,
    Set(Integrity),
    Test(Integrity),
}

impl Request {
    /// Ordinary changes use a single checked heap operation. Intercepted
    /// changes are visible one at a time and may run arbitrary guest code.
    pub fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        target: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.check(host)?;
        heap.check_value(target)?;
        let Value::Object(id) = target else {
            return Ok(Complete(Return(match self {
                Self::IsExtensible => Value::Boolean(false),
                Self::Test(_) => Value::Boolean(true),
                Self::Prevent | Self::Set(_) => target,
            })));
        };
        if jillclimb_descriptor_value::requires_dispatch(heap.kind(id)?) {
            let method = match self {
                Self::IsExtensible | Self::Test(_) => ReflectMethod::IsExtensible,
                Self::Prevent | Self::Set(_) => ReflectMethod::PreventExtensions,
            };
            return reflect(
                heap,
                method,
                Arguments::One(target),
                Resume(Phase::Status(id, self)),
            );
        }
        let result = match self {
            Self::IsExtensible => Value::Boolean(heap.extensible(id)?),
            Self::Test(level) => Value::Boolean(heap.test_integrity(host, budget, id, level)?),
            Self::Prevent => {
                heap.prevent_extensions(host, budget, id)?;
                target
            }
            Self::Set(level) => {
                heap.set_integrity(host, budget, id, level)?;
                target
            }
        };
        Ok(Complete(Return(result)))
    }

    async fn status<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        id: ObjectId,
        status: bool,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (level, test) = match self {
            Self::IsExtensible => return Ok(Complete(Return(Value::Boolean(status)))),
            Self::Prevent | Self::Set(_) if !status => {
                let message = jillclimb_error_object::Diagnostic::Type(
                    "could not prevent extensions on this object",
                );
                let error = pin!(message.create(host, budget, heap)).await?;
                return Ok(Complete(Throw(Value::Object(error))));
            }
            Self::Prevent => return Ok(Complete(Return(Value::Object(id)))),
            Self::Test(_) if status => return Ok(FALSE),
            Self::Test(level) => (level, true),
            Self::Set(level) => (level, false),
        };
        reflect(
            heap,
            ReflectMethod::OwnKeys,
            Arguments::One(Value::Object(id)),
            Resume(Phase::Keys(Plan { id, level, test })),
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Status(ObjectId, Request),
    Keys(Plan),
    Attributes(Scan, PropertyKey),
    Defined(Scan),
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    id: ObjectId,
    level: Integrity,
    test: bool,
}

#[derive(Clone, Copy, Debug)]
struct Scan {
    plan: Plan,
    keys: Array,
}

impl Scan {
    async fn next<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let target = Value::Object(self.plan.id);
        let Some(key) = self.keys.next(host, budget, heap)? else {
            return Ok(Complete(Return(if self.plan.test {
                Value::Boolean(true)
            } else {
                target
            })));
        };
        if !self.plan.test && self.plan.level == Integrity::Sealed {
            // Sealing defines every listed key, even if it disappeared.
            return pin!(self.define(host, budget, heap, key, false)).await;
        }
        jillclimb_proxy_trap::own_attributes(
            heap,
            self.plan.id,
            key,
            Resume(Phase::Attributes(self, key)),
        )
    }

    async fn define<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        key: PropertyKey,
        read_only: bool,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let update = Partial {
            configurable: Some(false),
            enumerable: None,
            change: if read_only {
                Change::Data {
                    value: None,
                    writable: Some(false),
                }
            } else {
                Change::Generic
            },
        };
        pin!(jillclimb_descriptor_value::request(
            host,
            budget,
            heap,
            self.plan.id,
            key,
            update,
            Resume(Phase::Defined(self))
        ))
        .await
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(Complete(Throw(value)));
    }
    let scan = match next.0 {
        Phase::Status(id, request) => {
            let Value::Boolean(status) = value else {
                return Err(Fault::InvalidState);
            };
            return pin!(request.status(host, budget, heap, id, status)).await;
        }
        Phase::Keys(plan) => Scan {
            plan,
            keys: Array::new(heap, value)?,
        },
        Phase::Attributes(scan, key) => {
            if let Some(attributes) = jillclimb_proxy_trap::attributes(host, budget, heap, value)? {
                if !scan.plan.test {
                    let data = matches!(attributes.kind, AttributeKind::Data { .. });
                    return pin!(scan.define(host, budget, heap, key, data)).await;
                }
                let writable = matches!(attributes.kind, AttributeKind::Data { writable: true });
                if attributes.configurable || (scan.plan.level == Integrity::Frozen && writable) {
                    return Ok(FALSE);
                }
            }
            scan
        }
        Phase::Defined(scan) => {
            let Value::Boolean(success) = value else {
                return Err(Fault::InvalidState);
            };
            if !success {
                return Ok(TYPE_ERROR);
            }
            scan
        }
    };
    pin!(scan.next(host, budget, heap)).await
}
