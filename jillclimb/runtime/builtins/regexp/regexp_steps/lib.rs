//! Resumable conversions and property access for regular expression methods.
//! Only the operation and the primitive continuation cross guest calls.

#![no_std]

use core::pin::pin;

use jillclimb_access::{Selection, Set};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, PendingGetter, index_units};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_property::Descriptor;
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const LAST_INDEX: &[u8; 9] = b"lastIndex";
const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

/// The successful result of each conversion is a primitive. Reads of
/// index and arbitrary captures preserve the original guest value.
#[derive(Clone, Copy, Debug)]
pub enum Op {
    String(Value),
    /// Resolve all guest string conversions while leaving inline
    /// spellings out of the heap until the caller publishes its result.
    Text(Value),
    Number(Value),
    Flags(ObjectId),
    /// Read observable flags without interning primitive spellings.
    FlagsText(ObjectId),
    LastIndex(ObjectId),
    LastLength(ObjectId),
    SetIndex(ObjectId, Value),
    /// Advance a dynamic lastIndex after a global zero-length match.
    Advance {
        receiver: ObjectId,
        input: StringId,
        unicode: bool,
    },
    Whole(ObjectId),
    WholeText(ObjectId),
    Index(ObjectId),
    Groups(ObjectId),
    GetLength(ObjectId),
    GetIndex(ObjectId, usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Get(PendingGetter<Conversion>),
    Flags(bool, jillclimb_regexp_get::FlagsResume),
    Number(Numeric, jillclimb_primitive::Resume),
    ToNumber(NumberResume),
    Text(Textual, jillclimb_text_primitive::Resume),
    Set,
    Reflected,
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Raw,
    Text(Textual),
    Number(Numeric),
}

impl Conversion {
    async fn begin<H>(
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
            Self::Raw => Ok(CallStep::Complete(BuiltinStep::Return(value))),
            Self::Text(how) => {
                let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
                pin!(how.finish(host, budget, heap, step)).await
            }
            Self::Number(how) => {
                let step = pin!(jillclimb_primitive::begin(
                    host,
                    budget,
                    heap,
                    value,
                    Hint::Number
                ))
                .await?;
                pin!(how.finish(host, budget, heap, step)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Textual {
    Inline,
    Intern,
}

impl Textual {
    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<jillclimb_text_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|after| Resume(After::Text(self, after))));
        };
        let result = match self {
            Self::Inline => (!matches!(value, Value::Symbol(_))).then_some(value),
            Self::Intern => pin!(jillclimb_coerce::to_string(host, budget, heap, value))
                .await?
                .map(Value::String),
        };
        budget.check(host)?;
        Ok(CallStep::Complete(
            result.map_or(TYPE_ERROR, BuiltinStep::Return),
        ))
    }
}

#[derive(Clone, Copy, Debug)]
enum Numeric {
    Length,
    Advance(ObjectId, StringId, bool),
}

impl Numeric {
    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(step.map_resume(|after| Resume(After::Number(self, after))));
        };
        let result = match self {
            Self::Length => jillclimb_coerce::to_number(host, budget, heap, value)?
                .map(|number| Value::Number(Length::from_number(number).number())),
            Self::Advance(receiver, input, unicode) => {
                let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
                    return Ok(CallStep::Complete(TYPE_ERROR));
                };
                let next = next_index(heap.string(input)?, unicode, n)?;
                return pin!(assign(host, budget, heap, receiver, next)).await;
            }
        };
        budget.check(host)?;
        Ok(CallStep::Complete(
            result.map_or(TYPE_ERROR, BuiltinStep::Return),
        ))
    }
}

/// A plain `ToNumber` cannot resume a flags lookup, property write or index advance.
#[derive(Clone, Copy, Debug)]
pub struct NumberResume(jillclimb_primitive::Resume);

/// Charge the protocol step as for `Op::Number`, keeping only the primitive conversion.
pub async fn number<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    pending: Option<NumberResume>,
) -> Result<CallStep<NumberResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(NumberResume(after)) = pending {
        after.check_heap(heap)?;
    }
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    if pending.is_some() {
        heap.check_value(value)?;
    }
    pin!(number_step(host, budget, heap, value, pending)).await
}

async fn number_step<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    value: Value,
    pending: Option<NumberResume>,
) -> Result<CallStep<NumberResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let step = match pending {
        None => {
            pin!(jillclimb_primitive::begin(
                host,
                budget,
                heap,
                value,
                Hint::Number
            ))
            .await?
        }
        Some(pending) => {
            pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                pending.0,
                Ok(value)
            ))
            .await?
        }
    };
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(NumberResume));
    };
    let result = jillclimb_coerce::to_number(host, budget, heap, value)?.map(Value::Number);
    budget.check(host)?;
    Ok(CallStep::Complete(
        result.map_or(TYPE_ERROR, BuiltinStep::Return),
    ))
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    op: Op,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let last = LAST_INDEX.map(u16::from);
    let index = b"index".map(u16::from);
    let groups = b"groups".map(u16::from);
    let length = b"length".map(u16::from);
    let zero = [u16::from(b'0')];
    let mut digits = [0u16; 20];
    let (id, name, how) = match op {
        Op::String(value) => {
            return pin!(Conversion::Text(Textual::Intern).begin(host, budget, heap, value)).await;
        }
        Op::Text(value) => {
            return pin!(Conversion::Text(Textual::Inline).begin(host, budget, heap, value)).await;
        }
        Op::Number(value) => {
            let step = pin!(number_step(host, budget, heap, value, None)).await?;
            return Ok(step.map_resume(|p| Resume(After::ToNumber(p))));
        }
        Op::Flags(id) | Op::FlagsText(id) => {
            let temporary = matches!(op, Op::FlagsText(_));
            let step = pin!(jillclimb_regexp_get::begin_flags(host, budget, heap, id)).await?;
            return pin!(flags(host, budget, heap, temporary, step)).await;
        }
        Op::SetIndex(id, value) => return pin!(assign(host, budget, heap, id, value)).await,
        Op::LastIndex(id) => (id, last.as_slice(), Conversion::Raw),
        Op::LastLength(id) => (id, last.as_slice(), Conversion::Number(Numeric::Length)),
        Op::Advance {
            receiver,
            input,
            unicode,
        } => (
            receiver,
            last.as_slice(),
            Conversion::Number(Numeric::Advance(receiver, input, unicode)),
        ),
        Op::Whole(id) => (id, zero.as_slice(), Conversion::Text(Textual::Intern)),
        Op::WholeText(id) => (id, zero.as_slice(), Conversion::Text(Textual::Inline)),
        Op::Index(id) => (id, index.as_slice(), Conversion::Raw),
        Op::Groups(id) => (id, groups.as_slice(), Conversion::Raw),
        Op::GetLength(id) => (id, length.as_slice(), Conversion::Number(Numeric::Length)),
        Op::GetIndex(id, slot) => (
            id,
            index_units(slot, &mut digits).ok_or(Fault::Overflow)?,
            Conversion::Raw,
        ),
    };
    let step = pin!(jillclimb_proxy_trap::read_named(
        host, budget, heap, id, name
    ))
    .await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return suspend(heap, step, |pending| Resume(After::Get(pending)), |()| how);
    };
    pin!(how.begin(host, budget, heap, value)).await
}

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
    // Reject a foreign reply before charging it, even if the getter threw.
    match resume.0 {
        After::Get(pending) => {
            pending.enter(heap)?;
        }
        After::Number(_, pending) | After::ToNumber(NumberResume(pending)) => {
            pending.check_heap(heap)?
        }
        After::Text(_, pending) => pending.check_heap(heap)?,
        After::Flags(_, pending) => jillclimb_regexp_get::Resume::from(pending).check_heap(heap)?,
        After::Set | After::Reflected => {}
    }
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(error) => return Ok(CallStep::Complete(BuiltinStep::Throw(error))),
    };
    heap.check_value(value)?;
    match resume.0 {
        After::ToNumber(pending) => {
            let step = pin!(number_step(host, budget, heap, value, Some(pending))).await?;
            Ok(step.map_resume(|p| Resume(After::ToNumber(p))))
        }
        After::Get(pending) => pin!(pending.enter(heap)?.begin(host, budget, heap, value)).await,
        After::Flags(temporary, after) => {
            let step = pin!(jillclimb_regexp_get::resume_flags(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await?;
            pin!(flags(host, budget, heap, temporary, step)).await
        }
        After::Text(how, after) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await?;
            pin!(how.finish(host, budget, heap, step)).await
        }
        After::Number(how, after) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                after,
                Ok(value)
            ))
            .await?;
            pin!(how.finish(host, budget, heap, step)).await
        }
        After::Set => Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined))),
        After::Reflected => {
            let Value::Boolean(written) = value else {
                return Err(Fault::InvalidState);
            };
            Ok(CallStep::Complete(if written {
                BuiltinStep::Return(Value::Undefined)
            } else {
                TYPE_ERROR
            }))
        }
    }
}

async fn flags<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    temporary: bool,
    step: CallStep<jillclimb_regexp_get::FlagsResume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(raw)) = step else {
        return Ok(step.map_resume(|state| Resume(After::Flags(temporary, state))));
    };
    let how = if temporary {
        Conversion::Text(Textual::Inline)
    } else {
        Conversion::Text(Textual::Intern)
    };
    pin!(how.begin(host, budget, heap, raw)).await
}

/// Advancing the maximum string position can produce exactly 2^53.
pub fn next_index<E>(input: &[u16], unicode: bool, position: f64) -> Result<Value, Fault<E>> {
    let index = Length::from_number(position).get();
    let next = jillclimb_regexp_index::advance(input, index, unicode).ok_or(Fault::Overflow)?;
    let number = jillclimb_binary::from_int64(i64::try_from(next).map_err(|_| Fault::Overflow)?);
    Ok(Value::Number(number))
}

fn assign<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    value: Value,
) -> impl Future<Output = Result<CallStep<Resume>, Fault<H::Error>>>
where
    H: HeapHost,
{
    assign_with(host, budget, heap, id, value, (0, 0), |_, _| {
        Ok(Value::Undefined)
    })
}

/// Publish a staged result atomically with an ordinary lastIndex write.
/// A setter or intercepted write suspends before staging. After success,
/// the caller publishes the result without repeating the assignment.
pub async fn assign_with<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    id: ObjectId,
    value: Value,
    space: (usize, usize),
    stage: impl FnOnce(&mut Budget, &mut Heap<H>) -> Result<Value, Fault<H::Error>>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let name = LAST_INDEX.map(u16::from);
    let key = heap.find(host, budget, &name)?;
    let receiver = Value::Object(id);
    let selection = if let Some(key) = key {
        jillclimb_access::select(host, budget, heap, id, PropertyKey::String(key))?
    } else {
        jillclimb_access::select_named(host, budget, heap, id, &name)?
    };
    let descriptor = match selection {
        Selection::Own(own) => Some(own),
        Selection::Absent => None,
        Selection::Namespace(_) => return Ok(CallStep::Complete(TYPE_ERROR)),
        Selection::Proxy(owner) | Selection::Indexed(owner, _) => {
            return pin!(intercepted(host, budget, heap, owner, key, value, receiver)).await;
        }
    };
    let action = if let Some(key) = key {
        jillclimb_access::prepare_descriptor(
            host,
            budget,
            heap,
            descriptor,
            PropertyKey::String(key),
            value,
            receiver,
        )?
    } else if heap.extensible(id)? {
        // No prototype can own this uninterned, non-virtual name.
        Set::Define {
            object: id,
            descriptor: Descriptor::data(value).into(),
            create: true,
        }
    } else {
        Set::Reject
    };
    budget.check(host)?;
    match action {
        Set::Reject => Ok(CallStep::Complete(TYPE_ERROR)),
        Set::Setter(callee) => Ok(CallStep::Call {
            callee,
            receiver,
            args: Arguments::One(value),
            resume: Resume(After::Set),
        }),
        Set::Define {
            object,
            descriptor,
            create,
        } => {
            let (mut slots, mut units) = space;
            if key.is_none() {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
                units = units.checked_add(name.len()).ok_or(Fault::Overflow)?;
            }
            if create {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            }
            if slots != 0 || units != 0 {
                pin!(heap.reserve(host, budget, slots, units)).await?;
            }
            let mut batch = heap.batch();
            let key = if let Some(key) = key {
                key
            } else {
                batch.intern(host, budget, &name)?
            };
            let result = stage(budget, &mut batch)?;
            let success =
                batch.commit_define(host, budget, object, PropertyKey::String(key), descriptor)?;
            Ok(CallStep::Complete(if success {
                BuiltinStep::Return(result)
            } else {
                TYPE_ERROR
            }))
        }
    }
}

/// Invoke the protected setter on the intercepting object. An inherited
/// trap observes the same receiver as an ordinary inherited accessor.
async fn intercepted<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    owner: ObjectId,
    key: Option<StringId>,
    value: Value,
    receiver: Value,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if key.is_none() {
        pin!(heap.reserve(host, budget, 1, LAST_INDEX.len())).await?;
    }
    let mut batch = heap.batch();
    let key = if let Some(key) = key {
        key
    } else {
        batch.intern(host, budget, &LAST_INDEX.map(u16::from))?
    };
    let step = jillclimb_proxy_trap::reflect(
        &batch,
        owner,
        Reflect::Set {
            key: PropertyKey::String(key).into(),
            receiver: Some(receiver),
            value,
        },
        Resume(After::Reflected),
    )?;
    budget.check(host)?;
    batch.commit();
    Ok(step)
}

/// Numeric references in a parked protocol have meaning only on this heap.
pub fn suspend<H, R, S, T>(
    heap: &mut Heap<H>,
    step: CallStep<R>,
    wrap: impl FnOnce(PendingGetter<S>) -> T,
    after: impl FnOnce(R) -> S,
) -> Result<CallStep<T>, Fault<H::Error>>
where
    H: HeapHost,
    R: Copy,
    T: Copy,
{
    let next = match step {
        CallStep::Complete(result) => return Ok(CallStep::Complete(result)),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => after(resume),
    };
    let pending = wrap(heap.suspend_getter(next)?);
    Ok(step.map_resume(|_| pending))
}
