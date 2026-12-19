//! ECMA-262 `ObjectDefineProperties`. Finish descriptor conversion before
//! defining any properties. Guest calls are returned to the VM.
#![no_std]

use core::pin::pin;

use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_descriptor_read::Read;
use jillclimb_descriptor_value::requires_dispatch;
use jillclimb_heap::{Heap, HeapHost, Keys, ObjectKind, snapshot_keys};
use jillclimb_intrinsic::ReflectMethod;
use jillclimb_key_list::Array;
use jillclimb_key_scope::KeyScope;
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Kind, Partial};
use jillclimb_proxy_trap::reflect;
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
    Enumerability(PropertyKey),
    Attributes,
    Read(jillclimb_descriptor_read::Resume),
    Define(jillclimb_property_definition::Resume),
    Applied,
}

#[derive(Clone, Copy, Debug)]
struct Plan {
    keys: Keys,
    source: ObjectId,
    target: Target,
}

/// A complete conversion without a getter or trap. Never put this in
/// a continuation: guest code can change any of the descriptor fields.
struct DataFields {
    object: ObjectId,
    update: Partial,
}

impl Plan {
    /// Collection, reservation and definition are separate phases. Do
    /// not keep a collection or reservation poll on the native stack
    /// while applying a descriptor to an exotic target.
    async fn advance<H>(
        mut self,
        host: &H,
        mut scope: KeyScope<'_, H>,
        returned: Option<(Phase, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (budget, heap) = scope.parts();
        let step = 'advance: {
            let definition = match self.progress(host, budget, heap, returned)? {
                Progress::Step(step) => break 'advance Ok(step),
                Progress::Collect(read) => {
                    let collected = pin!(self.collect(host, budget, heap, read)).await?;
                    if let Some(step) = collected {
                        break 'advance Ok(step);
                    }
                    let done = pin!(self.prepare(host, budget, heap)).await?;
                    if let Some(result) = done {
                        break 'advance Ok(Complete(result));
                    }
                    None
                }
                Progress::Apply(resumed) => resumed,
            };
            pin!(self.apply(host, budget, heap, definition)).await
        };
        scope.finish(step)
    }

    fn progress<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        returned: Option<(Phase, Value)>,
    ) -> Result<Progress, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let progress = match returned {
            None => Progress::Collect(None),
            Some((Phase::Enumerability(key), value)) => {
                let own = jillclimb_proxy_trap::attributes(host, budget, heap, value)?;
                if own.is_some_and(|a| a.enumerable) {
                    let step = reflect(
                        heap,
                        ReflectMethod::Get,
                        Arguments::Two([Value::Object(self.source), key.value()]),
                        Resume(Next::Plan(self, Phase::Attributes)),
                    );
                    return Ok(Progress::Step(step?));
                }
                Progress::Collect(None)
            }
            Some((Phase::Attributes, value)) => {
                Progress::Collect(Some(attributes(host, budget, heap, value)?))
            }
            Some((Phase::Read(next), value)) => {
                Progress::Collect(Some(next.read(host, budget, heap, value)?))
            }
            Some((Phase::Define(next), value)) => Progress::Apply(Some((next, value))),
            Some((Phase::Applied, Value::Boolean(true))) => Progress::Apply(None),
            Some((Phase::Applied, Value::Boolean(false))) => Progress::Step(TYPE_ERROR),
            Some((Phase::Applied, _)) => return Err(Fault::InvalidState),
        };
        Ok(progress)
    }

    async fn collect<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut resumed: Option<Read>,
    ) -> Result<Option<CallStep<Resume>>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut previous: Option<DataFields> = None;
        loop {
            let read = if let Some(read) = resumed.take() {
                read
            } else {
                let Some(key) = self.keys.next_funded(host, budget, heap).await? else {
                    break;
                };
                if requires_dispatch(heap.kind(self.source)?) {
                    let step = jillclimb_proxy_trap::own_attributes(
                        heap,
                        self.source,
                        key,
                        Resume(Next::Plan(*self, Phase::Enumerability(key))),
                    )?;
                    return Ok(Some(step));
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
                    } => return Ok(Some(self.getter(callee, self.source, Phase::Attributes))),
                };
                let Value::Object(object) = value else {
                    return Ok(Some(TYPE_ERROR));
                };
                if let Some(fields) = &previous
                    && fields.object == object
                {
                    Read::Complete(fields.update)
                } else {
                    let read = jillclimb_descriptor_read::read(host, budget, heap, object)?;
                    if let Read::Complete(update) = read {
                        previous = Some(DataFields { object, update });
                    }
                    read
                }
            };
            match read {
                Read::Complete(update) => self.keys.stage(host, budget, heap, update)?,
                Read::Invalid => return Ok(Some(TYPE_ERROR)),
                Read::Intercept(next) => {
                    let step = pin!(next.intercept(host, budget, heap)).await?;
                    return Ok(Some(
                        step.map_resume(|next| Resume(Next::Plan(*self, Phase::Read(next)))),
                    ));
                }
                Read::Getter {
                    callee,
                    receiver,
                    resume,
                } => {
                    return Ok(Some(self.getter(callee, receiver, Phase::Read(resume))));
                }
            }
        }
        Ok(None)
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
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Option<BuiltinStep>, Fault<H::Error>>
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
            return Ok(None);
        }
        while let Some(key) = self.keys.next_funded(host, budget, heap).await? {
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
        let object = match self.target {
            Target::Create(prototype) => {
                let mut batch = heap.batch();
                let id = batch.create_object(host, budget, ObjectKind::Ordinary, prototype)?;
                if !pin!(self.define_reserved(host, budget, &mut batch, id)).await? {
                    return Err(Fault::InvalidState);
                }
                budget.check(host)?;
                batch.commit();
                id
            }
            Target::Existing(id) => {
                // A length conversion can run guest code. All other
                // non-intercepted targets have sufficient capacity now.
                if matches!(heap.kind(id)?, ObjectKind::Array { .. }) {
                    return Ok(None);
                }
                if !pin!(self.define_reserved(host, budget, heap, id)).await? {
                    return Ok(Some(Error(ErrorKind::Type)));
                }
                id
            }
        };
        Ok(Some(Return(Value::Object(object))))
    }

    /// An existing target keeps earlier writes if a later property
    /// rejects a descriptor. A new target stays inside its batch.
    async fn define_reserved<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        while let Some(key) = self.keys.next_funded(host, budget, heap).await? {
            if let Some(update) = self.keys.staged(heap)?
                && !heap.define(host, budget, object, key, update)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    async fn apply<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut resumed: Option<(jillclimb_property_definition::Resume, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Target::Existing(id) = self.target else {
            return Err(Fault::InvalidState);
        };
        loop {
            let step = if let Some((next, value)) = resumed.take() {
                pin!(jillclimb_property_definition::resume(
                    host,
                    budget,
                    heap,
                    next,
                    Ok(value)
                ))
                .await?
            } else {
                let Some(key) = self.keys.next_funded(host, budget, heap).await? else {
                    return Ok(Complete(Return(Value::Object(id))));
                };
                let Some(update) = self.keys.staged(heap)? else {
                    continue;
                };
                let kind = heap.kind(id)?;
                if requires_dispatch(kind) && !matches!(kind, ObjectKind::Proxy { .. }) {
                    return pin!(jillclimb_descriptor_value::request(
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
                pin!(jillclimb_property_definition::partial(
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

enum Progress {
    Step(CallStep<Resume>),
    Collect(Option<Read>),
    Apply(Option<(jillclimb_property_definition::Resume, Value)>),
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
    let scope = KeyScope::new(keys, budget, heap)?;
    pin!(plan.advance(host, scope, None)).await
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
        budget.charge_fuel(host, 1).await?;
        let (Ok(value) | Err(value)) = result;
        heap.check_value(value)?;
        if result.is_err() {
            return scope.finish(Ok(Complete(Throw(value))));
        }
        let (plan, scope, returned) = match state.0 {
            Next::List(source, target) => {
                let array = Array::new(heap, value)?;
                let keys = pin!(array.capture(host, budget, heap, &[])).await?;
                let plan = Plan {
                    keys,
                    source,
                    target,
                };
                (plan, KeyScope::new(keys, budget, heap)?, None)
            }
            Next::Plan(plan, phase) => (plan, scope, Some((phase, value))),
        };
        pin!(plan.advance(host, scope, returned)).await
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
    jillclimb_descriptor_read::read(host, budget, heap, object)
}
