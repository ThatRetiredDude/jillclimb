//! ECMA-262 `ObjectDefineProperties`. Finish descriptor conversion before
//! defining any properties. Guest calls are returned to the VM.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::BuiltinStep::{Error, Return, Throw};
use call::CallStep::Complete;
use call::{Arguments, CallStep, ErrorKind};
use descriptor_read::Read;
use descriptor_value::requires_dispatch;
use heap::{Heap, HeapHost, Keys, ObjectKind, snapshot_keys};
use intrinsic::ReflectMethod;
use key_list::{Array, as_value};
use key_scope::KeyScope;
use policy::{Budget, Fault, Resource};
use property::Kind;
use proxy_trap::reflect;
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: CallStep<Resume> = Complete(Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub enum Target {
    Existing(ObjectId),
    /// The fresh object is unreachable until all definitions succeed.
    Create(Option<ObjectId>),
}

/// The calling guest frame owns the temporary descriptor list.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    const fn keys(self) -> Option<Keys> {
        match self.0 {
            Next::List(..) => None,
            Next::Plan(plan, _) => Some(plan.keys),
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
enum Next {
    List(ObjectId, Target),
    Plan(Plan, Phase),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Descriptor(PropertyKey),
    Attributes,
    Read(descriptor_read::Resume),
    Define(property_definition::Resume),
    Applied,
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    keys: Keys,
    source: ObjectId,
    target: Target,
}

impl Plan {
    async fn begin<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scope = KeyScope::new(self.keys, budget, heap)?;
        let (budget, heap) = scope.parts();
        let step = pin!(self.collect(host, budget, heap, None)).await;
        scope.finish(step)
    }

    async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        phase: Phase,
        value: Value,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let read = match phase {
            Phase::Descriptor(key) => {
                let desc = proxy_trap::descriptor(host, budget, heap, value)?;
                if desc.is_some_and(|d| d.enumerable) {
                    return reflect(
                        heap,
                        ReflectMethod::Get,
                        Arguments::Two([Value::Object(self.source), as_value(key)]),
                        Resume(Next::Plan(self, Phase::Attributes)),
                    );
                }
                None
            }
            Phase::Attributes => Some(attributes(host, budget, heap, value)?),
            Phase::Read(next) => Some(next.read(host, budget, heap, value)?),
            Phase::Define(next) => {
                let step = pin!(property_definition::resume(
                    host,
                    budget,
                    heap,
                    next,
                    Ok(value)
                ))
                .await?;
                return pin!(self.apply(host, budget, heap, Some(step))).await;
            }
            Phase::Applied => {
                let Value::Boolean(success) = value else {
                    return Err(Fault::InvalidState);
                };
                if !success {
                    return Ok(TYPE_ERROR);
                }
                return pin!(self.apply(host, budget, heap, None)).await;
            }
        };
        pin!(self.collect(host, budget, heap, read)).await
    }

    async fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut resumed: Option<Read>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            let read = if let Some(read) = resumed.take() {
                read
            } else {
                let Some(key) = self.keys.next(host, budget, heap)? else {
                    break;
                };
                if requires_dispatch(heap.kind(self.source)?) {
                    return reflect(
                        heap,
                        ReflectMethod::GetOwnPropertyDescriptor,
                        Arguments::Two([Value::Object(self.source), as_value(key)]),
                        Resume(Next::Plan(self, Phase::Descriptor(key))),
                    );
                }
                // Earlier getters can delete an own property or change its
                // enumerability. Newly added names are absent from the list.
                let Some(descriptor) = heap.own(host, budget, self.source, key)? else {
                    continue;
                };
                if !descriptor.enumerable {
                    continue;
                }
                let value = match descriptor.kind {
                    Kind::Data { value, .. } => value,
                    Kind::Accessor { get: None, .. } => Value::Undefined,
                    Kind::Accessor {
                        get: Some(callee), ..
                    } => return Ok(self.getter(callee, self.source, Phase::Attributes)),
                };
                attributes(host, budget, heap, value)?
            };
            match read {
                Read::Complete(update) => self.keys.stage(host, budget, heap, update)?,
                Read::Invalid => return Ok(TYPE_ERROR),
                Read::Intercept(next) => {
                    let step = pin!(next.intercept(host, budget, heap)).await?;
                    return Ok(step.map_resume(|next| Resume(Next::Plan(self, Phase::Read(next)))));
                }
                Read::Getter {
                    callee,
                    receiver,
                    resume,
                } => {
                    return Ok(self.getter(callee, receiver, Phase::Read(resume)));
                }
            }
        }
        pin!(self.prepare(host, budget, heap)).await
    }

    const fn getter(self, callee: ObjectId, receiver: ObjectId, phase: Phase) -> CallStep<Resume> {
        CallStep::Call {
            callee,
            receiver: Value::Object(receiver),
            args: Arguments::None,
            resume: Resume(Next::Plan(self, phase)),
        }
    }

    async fn prepare<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // Ensure enough capacity for all ordinary writes before touching
        // the target. Guest calls in ArraySetLength can change this bound.
        let mut slots = usize::from(matches!(self.target, Target::Create(_)));
        self.keys.rewind();
        if let Target::Existing(id) = self.target
            && requires_dispatch(heap.kind(id)?)
        {
            // Probing an exotic target before applying its definitions
            // would add observable internal-method calls.
            return pin!(self.apply(host, budget, heap, None)).await;
        }
        while let Some(key) = self.keys.next(host, budget, heap)? {
            if self.keys.staged(heap)?.is_none() {
                continue;
            }
            if let Target::Existing(id) = self.target
                && (!heap.extensible(id)? || heap.own(host, budget, id, key)?.is_some())
            {
                continue;
            }
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        }
        pin!(heap.reserve(host, budget, slots, 0)).await?;
        self.keys.rewind();
        if let Target::Create(prototype) = self.target {
            let mut batch = heap.batch();
            let id = batch.create_object(host, budget, ObjectKind::Ordinary, prototype)?;
            while let Some(key) = self.keys.next(host, budget, &batch)? {
                if let Some(update) = self.keys.staged(&batch)?
                    && !batch.define(host, budget, id, key, update)?
                {
                    return Err(Fault::InvalidState);
                }
            }
            budget.check(host)?;
            batch.commit();
            return Ok(Complete(Return(Value::Object(id))));
        }
        pin!(self.apply(host, budget, heap, None)).await
    }

    async fn apply<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut resumed: Option<CallStep<property_definition::Resume>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Target::Existing(id) = self.target else {
            return Err(Fault::InvalidState);
        };
        loop {
            let step = if let Some(step) = resumed.take() {
                step
            } else {
                let Some(key) = self.keys.next(host, budget, heap)? else {
                    return Ok(Complete(Return(Value::Object(id))));
                };
                let Some(update) = self.keys.staged(heap)? else {
                    continue;
                };
                let kind = heap.kind(id)?;
                if requires_dispatch(kind) && !matches!(kind, ObjectKind::Proxy { .. }) {
                    return pin!(descriptor_value::request(
                        host,
                        budget,
                        heap,
                        id,
                        key,
                        update,
                        Resume(Next::Plan(self, Phase::Applied))
                    ))
                    .await;
                }
                pin!(property_definition::partial(
                    host, budget, heap, id, key, update
                ))
                .await?
            };
            // A guest rejection preserves earlier successful definitions.
            if let Complete(Return(Value::Boolean(applied))) = step {
                if !applied {
                    return Ok(TYPE_ERROR);
                }
            } else {
                return Ok(step.map_resume(|next| Resume(Next::Plan(self, Phase::Define(next)))));
            }
        }
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    target: Target,
    properties: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if let Target::Existing(id) | Target::Create(Some(id)) = target {
        heap.check_value(Value::Object(id))?;
    }
    let Value::Object(source) = properties else {
        heap.check_value(properties)?;
        if matches!(properties, Value::Null)
            || matches!(properties, Value::Undefined) && matches!(target, Target::Existing(_))
        {
            return Ok(TYPE_ERROR);
        }
        // Only nonempty strings have enumerable own properties after boxing.
        // Their first index contains a string, an invalid descriptor value.
        if let Value::String(id) = properties
            && !heap.string(id)?.is_empty()
        {
            return Ok(TYPE_ERROR);
        }
        let object = match target {
            Target::Existing(id) => id,
            Target::Create(prototype) => {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                heap.create_object(host, budget, ObjectKind::Ordinary, prototype)?
            }
        };
        return Ok(Complete(Return(Value::Object(object))));
    };
    if requires_dispatch(heap.kind(source)?) {
        return reflect(
            heap,
            ReflectMethod::OwnKeys,
            Arguments::One(properties),
            Resume(Next::List(source, target)),
        );
    }
    let keys = pin!(snapshot_keys(host, budget, heap, source, &[])).await?;
    let plan = Plan {
        keys,
        source,
        target,
    };
    pin!(plan.begin(host, budget, heap)).await
}

pub fn resume<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    state: Resume,
    result: Result<Value, Value>,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    let scope = KeyScope::optional(state.keys(), budget, heap);
    async move {
        let mut scope = scope?;
        let (budget, heap) = scope.parts();
        budget.charge(host, Resource::Fuel, 1)?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        if result.is_err() {
            return scope.finish(Ok(Complete(Throw(value))));
        }
        let step = match state.0 {
            Next::List(source, target) => {
                let array = Array::new(heap, value)?;
                let keys = pin!(array.capture(host, budget, heap, &[])).await?;
                let plan = Plan {
                    keys,
                    source,
                    target,
                };
                pin!(plan.begin(host, budget, heap)).await
            }
            Next::Plan(plan, phase) => pin!(plan.resume(host, budget, heap, phase, value)).await,
        };
        scope.finish(step)
    }
}

fn attributes<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Read, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(object) = value else {
        return Ok(Read::Invalid);
    };
    descriptor_read::read(host, budget, heap, object)
}
