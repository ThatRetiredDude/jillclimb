//! VM property references that can reach a typed array's indexed elements.
#![no_std]

use core::pin::pin;

use jillclimb_access_vm::Action;
use jillclimb_bigint_convert::{FormatError, Radix};
use jillclimb_bigint_store::{BigIntHost, PendingIntegers};
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind, PendingGetter};
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_typed_index::Index;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

/// The key, value or abrupt result of an indexed access can carry a local
/// integer ID even on a number array. Retain both stores, never live bounds.
#[derive(Clone, Copy, Debug)]
pub struct Pending<T>(PendingGetter<PendingIntegers<T>>);

impl<T> Pending<T> {
    pub fn new<H>(views: &mut Views<'_, H>, state: T) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.integers.check_account(views.budget)?;
        let integer = views.integers.suspend(state)?;
        Ok(Self(views.heap.suspend_getter(integer)?))
    }

    pub fn enter<H>(self, views: &Views<'_, H>) -> Result<T, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.heap.check_payer(views.budget)?;
        views.heap.check_buffers(views.buffers)?;
        views.buffers.check_payer(views.budget)?;
        views.integers.check_account(views.budget)?;
        self.0.enter(views.heap)?.enter(views.integers)
    }
}

/// Only guest handles and the original reference survive a conversion.
/// Never keep a buffer witness across a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Ordinary(jillclimb_access_vm::Resume),
    Key(Pending<Reference>, jillclimb_primitive::Resume),
    Value(Assignment),
}

#[derive(Clone, Copy, Debug)]
struct Reference {
    object: ObjectId,
    action: Direct,
}

impl Reference {
    /// Finish the first conversion before polling either access path.
    /// An ordinary typed-array name can require another key spelling and
    /// virtual descriptor lookup during a module job.
    async fn convert<H>(
        views: &mut Views<'_, H>,
        key: Value,
    ) -> Result<CallStep<jillclimb_primitive::Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge_fuel(views.host, 1).await?;
        pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            key,
            Hint::String
        ))
        .await
    }

    async fn key<H>(
        self,
        views: &mut Views<'_, H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let CallStep::Complete(BuiltinStep::Return(key)) = step else {
            if let CallStep::Complete(done) = step {
                return Ok(CallStep::Complete(done));
            }
            let origin = Pending::new(views, self)?;
            return Ok(step.map_resume(|next| Resume(Phase::Key(origin, next))));
        };
        // Keep indexed reads and writes off the native stack while an
        // ordinary name walks descriptors or stages fresh heap storage.
        match index(views, key)? {
            Some(index) => pin!(self.element(views, index)).await,
            None => {
                let receiver = Value::Object(self.object);
                pin!(ordinary(views, receiver, key, self.action.ordinary())).await
            }
        }
    }

    async fn element<H>(
        self,
        views: &mut Views<'_, H>,
        index: Index,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let assigned = match self.action {
            Direct::Get => {
                let value = pin!(views.get(self.object, index))
                    .await?
                    .unwrap_or(Value::Undefined);
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            }
            Direct::Delete { strict } => {
                let present = views.has(self.object, index)?;
                let done = if strict && present {
                    BuiltinStep::Error(ErrorKind::Type)
                } else {
                    BuiltinStep::Return(Value::Boolean(!present))
                };
                return Ok(CallStep::Complete(done));
            }
            Direct::Set { value, .. } | Direct::Define(value) => value,
        };
        if views.is_immutable(self.object)? {
            let done = if matches!(self.action, Direct::Set { strict: false, .. }) {
                BuiltinStep::Return(assigned)
            } else {
                BuiltinStep::Error(ErrorKind::Type)
            };
            return Ok(CallStep::Complete(done));
        }
        if matches!(self.action, Direct::Define(_)) && !views.has(self.object, index)? {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        }
        let step = pin!(assign(
            views,
            self.object,
            index,
            assigned,
            Success::Operand
        ))
        .await?;
        Ok(step.map_resume(|next| Resume(Phase::Value(next))))
    }
}

/// The receiver is distinct from the lookup base. Never dispatch a super
/// reference as a direct indexed operation on the receiver.
pub enum Inherited {
    Get(ObjectId),
    Set {
        base: ObjectId,
        value: Value,
        strict: bool,
    },
}

impl Inherited {
    pub fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        receiver: Value,
        key: Value,
    ) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let action = match self {
            Self::Get(base) => Action::GetFrom(base),
            Self::Set {
                base,
                value,
                strict,
            } => Action::SetFrom {
                base,
                value,
                strict,
            },
        };
        ordinary(views, receiver, key, action)
    }
}

/// Indexed access requires the typed array itself as receiver. Neither
/// key-only conversion nor a super reference can enter this continuation.
#[derive(Clone, Copy, Debug)]
enum Direct {
    Get,
    Delete { strict: bool },
    Set { value: Value, strict: bool },
    Define(Value),
}

impl Direct {
    const fn new(action: Action) -> Option<Self> {
        match action {
            Action::Get => Some(Self::Get),
            Action::Delete { strict } => Some(Self::Delete { strict }),
            Action::Set { value, strict } => Some(Self::Set { value, strict }),
            Action::Define(value) => Some(Self::Define(value)),
            Action::ResolveKey | Action::GetFrom(_) | Action::SetFrom { .. } => None,
        }
    }

    const fn ordinary(self) -> Action {
        match self {
            Self::Get => Action::Get,
            Self::Delete { strict } => Action::Delete { strict },
            Self::Set { value, strict } => Action::Set { value, strict },
            Self::Define(value) => Action::Define(value),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Write {
    object: ObjectId,
    index: Index,
    result: Return,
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
            if let CallStep::Complete(done) = step {
                return Ok(CallStep::Complete(done));
            }
            let origin = Pending::new(views, self)?;
            return Ok(step.map_resume(|next| Assignment(origin, next)));
        };
        // Direct Set converts even for a missing element. A conversion
        // can detach, shrink or grow the buffer and change validity.
        let done = match views.set(self.object, self.index, value) {
            Ok(()) => BuiltinStep::Return(self.result.value(value)),
            Err(failure) => failure.completion()?,
        };
        Ok(CallStep::Complete(done))
    }
}

/// Select the result of a successful write without supplying an unrelated ID.
#[derive(Clone, Copy, Debug)]
pub enum Success {
    Operand,
    Receiver,
    True,
    Undefined,
}

impl Success {
    const fn bind(self, receiver: ObjectId, operand: Value) -> Return {
        match self {
            Self::Operand => match operand {
                Value::Object(object) => Return::Object(object),
                Value::Undefined
                | Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::String(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => Return::Primitive,
            },
            Self::Receiver => Return::Object(receiver),
            Self::True => Return::True,
            Self::Undefined => Return::Undefined,
        }
    }
}

// A primitive converts to itself immediately. Only object operands can
// suspend, so keep an object ID rather than a full extra value in the frame.
#[derive(Clone, Copy, Debug)]
enum Return {
    Primitive,
    Object(ObjectId),
    True,
    Undefined,
}

impl Return {
    const fn value(self, primitive: Value) -> Value {
        match self {
            Self::Primitive => primitive,
            Self::Object(object) => Value::Object(object),
            Self::True => Value::Boolean(true),
            Self::Undefined => Value::Undefined,
        }
    }
}

/// The only suspended step of a numeric write is value conversion.
#[derive(Clone, Copy, Debug)]
pub struct Assignment(Pending<Write>, jillclimb_primitive::Resume);

impl Assignment {
    /// A suspended conversion already carries the stores of the destination.
    /// A surrounding traversal can use it before handling an abrupt return.
    pub fn check_stores<H>(&self, views: &Views<'_, H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        self.0.enter(views).map(|_| ())
    }

    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let write = self.0.enter(views)?;
        let step = pin!(jillclimb_primitive::resume(
            views.host,
            views.budget,
            views.heap,
            self.1,
            result
        ))
        .await?;
        write.value(views, step)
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
    result: Success,
) -> Result<CallStep<Assignment>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let write = Write {
        object,
        index,
        result: result.bind(object, assigned),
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
    if let Some(action) = Direct::new(action)
        && let Value::Object(object) = receiver
        && matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
    {
        let reference = Reference { object, action };
        let step = pin!(Reference::convert(views, key)).await?;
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
            .await;
            step.map(|step| step.map_resume(|next| Resume(Phase::Ordinary(next))))
        }
        Phase::Key(reference, next) => {
            let reference = reference.enter(views)?;
            let step = pin!(jillclimb_primitive::resume(
                views.host,
                views.budget,
                views.heap,
                next,
                result
            ))
            .await;
            match step {
                Ok(step) => pin!(reference.key(views, step)).await,
                Err(error) => Err(error),
            }
        }
        Phase::Value(next) => {
            let step = pin!(next.resume(views, result)).await;
            step.map(|step| step.map_resume(|next| Resume(Phase::Value(next))))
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
        .map(|step| step.map_resume(jillclimb_access_vm::Resume::from))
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
    };
    step.map(|step| step.map_resume(|next| Resume(Phase::Ordinary(next))))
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
    let value = views.integers.get_for(views.budget, id)?;
    if value.bit_length().ok_or(Fault::Overflow)? > 70 {
        return Ok(None);
    }
    let mut digits = [0; 23];
    let mut tick = || views.budget.charge(views.host, Resource::Fuel, 1);
    match jillclimb_bigint_convert::format(value, Radix::DECIMAL, &mut digits, &mut tick) {
        Ok(text) => jillclimb_typed_index::classify(text),
        Err(FormatError::Interrupted(fault)) => Err(fault),
        Err(FormatError::Capacity | FormatError::SizeOverflow) => Err(Fault::InvalidState),
    }
}
