//! Proxy `[[OwnPropertyKeys]]` with explicit calls for nested internal methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_array_length::Step;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, KeyBuilder, Keys, ProxySlots};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::{Array, List};
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_proxy_trap::{Method, reflect};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    const fn keys(self) -> Option<Keys> {
        match self.0 {
            Phase::Lookup(_) | Phase::Forward | Phase::Result(_) | Phase::Length(..) => None,
            Phase::Element(read) => Some(read.builder.keys()),
            Phase::Extensible(report) | Phase::Target(report, _) => Some(report.list.keys()),
            Phase::Descriptor(check, _) => Some(check.report.list.keys()),
        }
    }

    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(keys) = self.keys() {
            keys.release(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Lookup(ProxySlots),
    Forward,
    Result(ObjectId),
    Length(Input, jillclimb_array_length::Resume),
    Element(Read),
    Extensible(Report),
    Target(Report, bool),
    Descriptor(Check, PropertyKey),
}

impl Phase {
    async fn advance<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self {
            Self::Lookup(slots) => invoke(heap, slots, value),
            Self::Forward => {
                Array::new(heap, value)?;
                Ok(Complete(Return(value)))
            }
            Self::Result(target) => {
                let Value::Object(array) = value else {
                    return Ok(TYPE_ERROR);
                };
                let key = pin!(jillclimb_array_like::length_key(host, budget, heap)).await?;
                reflect(
                    heap,
                    ReflectMethod::Get,
                    Arguments::Two([value, Value::String(key)]),
                    Resume(Self::Length(
                        Input { target, array },
                        jillclimb_array_length::Resume::getter(),
                    )),
                )
            }
            Self::Length(input, next) => pin!(input.length(host, budget, heap, next, value)).await,
            Self::Element(read) => pin!(read.next(host, budget, heap, Some(value))).await,
            Self::Extensible(report) => {
                let Value::Boolean(extensible) = value else {
                    return Err(Fault::InvalidState);
                };
                reflect(
                    heap,
                    ReflectMethod::OwnKeys,
                    Arguments::One(Value::Object(report.target)),
                    Resume(Self::Target(report, extensible)),
                )
            }
            Self::Target(report, extensible) => {
                let keys = Array::new(heap, value)?;
                let count = usize::try_from(keys.length()).map_err(|_| Fault::Overflow)?;
                let valid = extensible || count == report.list.length();
                let check = Check {
                    report,
                    keys,
                    extensible,
                    valid,
                };
                pin!(check.next(host, budget, heap)).await
            }
            Self::Descriptor(mut check, key) => {
                let descriptor = jillclimb_proxy_trap::descriptor(host, budget, heap, value)?;
                let required = !check.extensible || descriptor.is_some_and(|d| !d.configurable);
                if required && !check.report.list.contains(host, budget, heap, key)? {
                    check.valid = false;
                }
                pin!(check.next(host, budget, heap)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Input {
    target: ObjectId,
    array: ObjectId,
}

impl Input {
    async fn length<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        next: jillclimb_array_length::Resume,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match pin!(jillclimb_array_length::resume(
            host,
            budget,
            heap,
            next,
            Ok(value)
        ))
        .await?
        {
            Step::Length(length) => length.get(),
            Step::Invoke(step) => {
                return Ok(step.map_resume(|next| Resume(Phase::Length(self, next))));
            }
        };
        let builder = KeyBuilder::begin(host, budget, heap)?;
        let read = Read {
            input: self,
            builder,
            index: 0,
            length,
        };
        let mut scope = KeyScope::new(builder.keys(), budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = pin!(read.next(host, budget, heap, None)).await;
        scope.finish(step)
    }
}

#[derive(Clone, Copy, Debug)]
struct Read {
    input: Input,
    builder: KeyBuilder,
    index: usize,
    length: usize,
}

impl Read {
    async fn next<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        returned: Option<Value>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Some(value) = returned {
            // CreateListFromArrayLike rejects the first non-key immediately.
            let Some(key) = PropertyKey::from_value(value) else {
                return Ok(TYPE_ERROR);
            };
            pin!(self.builder.push(host, budget, heap, key)).await?;
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if self.index < self.length {
            let name = pin!(jillclimb_array_like::index_key(
                host, budget, heap, self.index
            ))
            .await?;
            return reflect(
                heap,
                ReflectMethod::Get,
                Arguments::Two([Value::Object(self.input.array), Value::String(name)]),
                Resume(Phase::Element(self)),
            );
        }
        let Some(list) = List::distinct(host, budget, heap, self.builder.keys())? else {
            return Ok(TYPE_ERROR);
        };
        if list.length() != self.length {
            return Err(Fault::InvalidState);
        }
        let target = self.input.target;
        reflect(
            heap,
            ReflectMethod::IsExtensible,
            Arguments::One(Value::Object(target)),
            Resume(Phase::Extensible(Report { target, list })),
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct Report {
    target: ObjectId,
    list: List,
}

#[derive(Clone, Copy, Debug)]
struct Check {
    report: Report,
    keys: Array,
    extensible: bool,
    valid: bool,
}

impl Check {
    async fn next<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Read every descriptor even after discovering a mismatch. A nested
        // proxy's later descriptor trap may run guest code or throw.
        if let Some(key) = self.keys.next(host, budget, heap)? {
            return reflect(
                heap,
                ReflectMethod::GetOwnPropertyDescriptor,
                Arguments::Two([Value::Object(self.report.target), key.value()]),
                Resume(Phase::Descriptor(self, key)),
            );
        }
        if !self.valid {
            return Ok(TYPE_ERROR);
        }
        let array = pin!(self.report.list.publish(host, budget, heap)).await?;
        Ok(Complete(Return(Value::Object(array))))
    }
}

/// The caller checks revocation before copying the target and handler.
/// Revocation during trap lookup cannot invalidate these local references.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    slots: ProxySlots,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let step = pin!(jillclimb_proxy_trap::lookup(
        host,
        budget,
        heap,
        slots,
        ReflectMethod::OwnKeys
    ))
    .await?;
    if let Complete(Return(value)) = step {
        invoke(heap, slots, value)
    } else {
        Ok(step.map_resume(|()| Resume(Phase::Lookup(slots))))
    }
}

/// Release the list on throw, cancellation, or even an unpolled drop.
pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let scope = KeyScope::optional(next.keys(), budget, heap);
    async move {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        budget.charge(host, Resource::Fuel, 1)?;
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                heap.check_value(error)?;
                return scope.finish(Ok(Complete(Throw(error))));
            }
        };
        heap.check_value(value)?;
        let step = pin!(next.0.advance(host, budget, heap, value)).await;
        scope.finish(step)
    }
}

fn invoke<H>(
    heap: &Heap<H>,
    slots: ProxySlots,
    value: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let args = Arguments::One(Value::Object(slots.target));
    match jillclimb_proxy_trap::method(heap, value)? {
        Method::Absent => reflect(heap, ReflectMethod::OwnKeys, args, Resume(Phase::Forward)),
        Method::Invalid => Ok(TYPE_ERROR),
        Method::Trap(callee) => Ok(CallStep::Call {
            callee,
            receiver: Value::Object(slots.handler),
            args,
            resume: Resume(Phase::Result(slots.target)),
        }),
    }
}
