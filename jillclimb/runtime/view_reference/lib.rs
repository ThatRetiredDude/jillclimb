//! VM property references that can reach a typed array's indexed elements.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_typed_index::Index;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

/// Only guest handles and the original reference survive a conversion.
/// Never keep a buffer witness across a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Ordinary(jillclimb_access_vm::Resume),
    Key(Reference, jillclimb_primitive::Resume),
    Value(Assignment),
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    object: ObjectId,
    action: Action,
}

impl Reference {
    async fn key<H>(
        self,
        views: &mut Views<'_, H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(key)) = step else {
            return Ok(step.map_resume(|next| Resume(Phase::Key(self, next))));
        };
        let receiver = Value::Object(self.object);
        let Some(index) = index(views, key)? else {
            return pin!(ordinary(views, receiver, key, self.action)).await;
        };
        if let Action::Get = self.action {
            let value = pin!(views.get(self.object, index))
                .await?
                .unwrap_or(Value::Undefined);
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        }
        if let Action::Delete { strict } = self.action {
            let present = views.has(self.object, index)?;
            let done = if strict && present {
                BuiltinStep::Error(ErrorKind::Type)
            } else {
                BuiltinStep::Return(Value::Boolean(!present))
            };
            return Ok(CallStep::Complete(done));
        }
        let (Action::Set {
            value: assigned, ..
        }
        | Action::Define(assigned)) = self.action
        else {
            return Err(Fault::InvalidState);
        };
        if views.is_immutable(self.object)? {
            let done = if matches!(self.action, Action::Set { strict: false, .. }) {
                BuiltinStep::Return(assigned)
            } else {
                BuiltinStep::Error(ErrorKind::Type)
            };
            return Ok(CallStep::Complete(done));
        }
        if matches!(self.action, Action::Define(_)) && !views.has(self.object, index)? {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        }
        let step = pin!(assign(views, self.object, index, assigned, assigned)).await?;
        Ok(step.map_resume(|next| Resume(Phase::Value(next))))
    }
}

#[derive(Clone, Copy, Debug)]
struct Write {
    object: ObjectId,
    index: Index,
    result: Value,
}

impl Write {
    fn value<H>(
        self,
        views: &mut Views<'_, H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Assignment>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|next| Assignment(self, next)));
        };
        // Direct Set converts even for a missing element. A conversion
        // can detach, shrink or grow the buffer and change validity.
        let done = match views.set(self.object, self.index, value) {
            Ok(()) => BuiltinStep::Return(self.result),
            Err(failure) => failure.completion()?,
        };
        Ok(CallStep::Complete(done))
    }
}

/// The only suspended step of a numeric write is value conversion.
#[derive(Clone, Copy, Debug)]
pub struct Assignment(Write, jillclimb_primitive::Resume);

impl Assignment {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = pin!(jillclimb_primitive::resume(
            views.host,
            views.budget,
            views.heap,
            self.1,
            result
        ))
        .await?;
        self.0.value(views, step)
    }
}

/// Classify a primitive key without retaining a temporary spelling.
pub fn index<H>(views: &mut Views<'_, H>, key: Value) -> Result<Option<Index>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    Ok(match key {
        Value::Number(n) => Some(Index::number(n)),
        Value::String(name) => jillclimb_typed_index::classify(views.heap.string(name)?)?,
        Value::Symbol(_) | Value::Null | Value::Undefined | Value::Boolean(_) => None,
        Value::BigInt(id) => integer_index(views, id)?,
        Value::Object(_) => return Err(Fault::InvalidState),
    })
}

/// Assign a numeric element after any descriptor checks. Callers choose
/// the success value required by the guest operation.
pub async fn assign<H>(
    views: &mut Views<'_, H>,
    object: ObjectId,
    index: Index,
    assigned: Value,
    result: Value,
) -> Result<CallStep<Assignment>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let write = Write {
        object,
        index,
        result,
    };
    let step = pin!(jillclimb_primitive::begin(
        views.host,
        views.budget,
        views.heap,
        assigned,
        Hint::Number
    ))
    .await?;
    write.value(views, step)
}

pub async fn begin<H>(
    views: &mut Views<'_, H>,
    receiver: Value,
    key: Value,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    if matches!(
        action,
        Action::Get | Action::Set { .. } | Action::Define(_) | Action::Delete { .. }
    ) && let Value::Object(object) = receiver
        && matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
    {
        views.budget.charge_fuel(views.host, 1).await?;
        let reference = Reference { object, action };
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            key,
            Hint::String
        ))
        .await?;
        return pin!(reference.key(views, step)).await;
    }
    // TODO(anp) resolve inherited indexed elements where ordinary
    // lookup currently stops at a typed array with Fault::Unsupported.
    pin!(ordinary(views, receiver, key, action)).await
}

pub async fn resume<H>(
    views: &mut Views<'_, H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    match resume.0 {
        Phase::Ordinary(next) => {
            let step = pin!(jillclimb_access_vm::resume(
                views.host,
                views.budget,
                views.heap,
                views.integers,
                next,
                result
            ))
            .await?;
            Ok(step.map_resume(|next| Resume(Phase::Ordinary(next))))
        }
        Phase::Key(reference, next) => {
            let step = pin!(jillclimb_primitive::resume(
                views.host,
                views.budget,
                views.heap,
                next,
                result
            ))
            .await?;
            pin!(reference.key(views, step)).await
        }
        Phase::Value(next) => {
            let step = pin!(next.resume(views, result)).await?;
            Ok(step.map_resume(|next| Resume(Phase::Value(next))))
        }
    }
}

async fn ordinary<H>(
    views: &mut Views<'_, H>,
    receiver: Value,
    key: Value,
    action: Action,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    // String and symbol keys require no ToPrimitive conversion. Release
    // the conversion stack before selecting or applying their descriptors.
    let step = if let Some(key) = PropertyKey::from_value(key) {
        pin!(jillclimb_access_vm::resolved(
            views.host,
            views.budget,
            views.heap,
            receiver,
            key,
            action
        ))
        .await
    } else {
        pin!(jillclimb_access_vm::begin(
            views.host,
            views.budget,
            views.heap,
            views.integers,
            receiver,
            key,
            action
        ))
        .await
    }?;
    Ok(step.map_resume(|next| Resume(Phase::Ordinary(next))))
}

/// Number spelling switches to exponential notation at 10^21. Larger
/// decimal integers are ordinary names. Every possible match fits in 70
/// bits, so 22 digits and an optional sign cover all candidates.
fn integer_index<H>(
    views: &mut Views<'_, H>,
    id: BigIntId,
) -> Result<Option<Index>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let value = views.integers.get(id)?;
    if value.bit_length().ok_or(Fault::Overflow)? > 70 {
        return Ok(None);
    }
    let mut digits = [0; 23];
    let mut tick = || views.budget.charge(views.host, Resource::Fuel, 1);
    match jillclimb_bigint_convert::format(value, 10, &mut digits, &mut tick) {
        Ok(text) => jillclimb_typed_index::classify(text),
        Err(jillclimb_bigint::Error::Interrupted(fault)) => Err(fault),
        Err(_) => Err(Fault::InvalidState),
    }
}
