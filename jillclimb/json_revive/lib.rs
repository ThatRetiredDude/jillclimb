//! ECMA-262 `InternalizeJSONProperty`. Read each member at visit time and
//! retain the value and original parse node across child callbacks.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, CallStep};
use heap::{Heap, ObjectKind};
use intrinsic::Intrinsic;
use json_work::{Children, Entry, JsonHost, Key, Visit, Work};
use policy::{Budget, Fault, Resource};
use property::Descriptor;
use value::{ObjectId, PropertyKey, StringId, Value};

const SOURCE: &str = "source";

/// No descriptor, guest borrow or native stack frame survives a call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    base: usize,
    frame: usize,
    source: StringId,
    reviver: ObjectId,
    getter: bool,
}

impl Resume {
    fn current<H>(&self, work: &Work<H>) -> Result<Visit, Fault<H::Error>>
    where
        H: JsonHost,
    {
        let Entry::Visit(visit) = work.read(self.frame)? else {
            return Err(Fault::InvalidState);
        };
        if self.frame <= self.base
            || visit
                .parent
                .is_some_and(|p| p <= self.base || p >= self.frame)
            || visit
                .original
                .is_some_and(|p| p < self.base || p >= self.frame)
        {
            return Err(Fault::InvalidState);
        }
        Ok(visit)
    }

    fn original_child<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        work: &Work<H>,
        parent: Option<usize>,
        name: StringId,
    ) -> Result<Option<usize>, Fault<H::Error>>
    where
        H: JsonHost,
    {
        let Some(parent) = parent else {
            return Ok(None);
        };
        let Entry::Parsed(record) = work.read(parent)? else {
            return Err(Fault::InvalidState);
        };
        let mut next = record.value.last;
        let mut before = self.frame;
        while let Some(relative) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let position = self
                .base
                .checked_add(relative.get())
                .ok_or(Fault::Overflow)?;
            if position <= parent || position >= before {
                return Err(Fault::InvalidState);
            }
            let Entry::Parsed(record) = work.read(position)? else {
                return Err(Fault::InvalidState);
            };
            if record.value.name == Some(name) {
                return Ok(Some(position));
            }
            before = position;
            next = record.value.previous;
        }
        Ok(None)
    }
}

enum Read {
    Get,
    Got(Value),
    Next,
}

/// Reserve the wrapper and first context before the parse batch starts.
/// Every later context is reserved separately after guest execution.
pub fn capacity(longest_token: usize) -> Option<(usize, usize)> {
    Some((7, longest_token.checked_add(SOURCE.len())?))
}

/// The first guest call is prepared in the same batch as the parsed graph.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    base: usize,
    source: StringId,
    reviver: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let Entry::Parsed(root) = work.read(base)? else {
        return Err(Fault::InvalidState);
    };
    let (holder, name) = json_work::holder(host, budget, heap, root.value.initial)?;
    let visit = Visit {
        holder,
        name,
        value: Value::Undefined,
        original: Some(base),
        parent: None,
        children: Children::None,
    };
    let frame = pin!(work.push(host, budget, Entry::Visit(visit))).await?;
    let state = Resume {
        base,
        frame,
        source,
        reviver,
        getter: false,
    };
    pin!(advance(host, budget, heap, work, state, Read::Get)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    mut state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let read = if state.getter {
        Read::Got(value)
    } else {
        let visit = state.current(work)?;
        let Some(parent) = visit.parent else {
            return Ok(CallStep::Complete(BuiltinStep::Return(value)));
        };
        let key = PropertyKey::String(visit.name);
        // Ignore false from either operation, including if an earlier
        // callback made this member non-configurable or the holder sealed.
        if let Value::Undefined = value {
            heap.delete(host, budget, visit.holder, key)?;
        } else {
            if heap.extensible(visit.holder)?
                && heap.own(host, budget, visit.holder, key)?.is_none()
            {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
            }
            heap.define(
                host,
                budget,
                visit.holder,
                key,
                Descriptor::data(value).into(),
            )?;
        }
        work.truncate(budget, state.frame)?;
        state.frame = parent;
        Read::Next
    };
    pin!(advance(host, budget, heap, work, state, read)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    mut state: Resume,
    mut read: Read,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut visit = state.current(work)?;
        let value = match read {
            Read::Next => None,
            Read::Got(value) => Some(value),
            Read::Get => match access::get(
                host,
                budget,
                heap,
                visit.holder,
                PropertyKey::String(visit.name),
            )? {
                Get::Value(value) => Some(value),
                Get::Getter(callee) => {
                    state.getter = true;
                    return Ok(CallStep::Call {
                        callee,
                        receiver: Value::Object(visit.holder),
                        args: Arguments::None,
                        resume: state,
                    });
                }
            },
        };
        if let Some(value) = value {
            visit.value = value;
            if let Some(index) = visit.original {
                let Entry::Parsed(original) = work.read(index)? else {
                    return Err(Fault::InvalidState);
                };
                if !original.value.initial.same_value(value) {
                    visit.original = None;
                }
            }
            if let Value::Object(object) = value {
                visit.children = if let ObjectKind::Array { length, .. } = heap.kind(object)? {
                    Children::Array {
                        next: 0,
                        end: length,
                    }
                } else {
                    let names = pin!(work.names(host, budget, heap, object)).await?;
                    Children::Names {
                        next: names.start,
                        end: names.end,
                    }
                };
            }
        }
        let name = match &mut visit.children {
            Children::Array { next, end } if *next < *end => {
                let index = usize::try_from(*next).map_err(|_| Fault::Overflow)?;
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                Some(pin!(array_like::index_key(host, budget, heap, index)).await?)
            }
            Children::Names { next, end } if *next < *end => {
                let Entry::Key(Key::Name(key)) = work.read(*next)? else {
                    return Err(Fault::InvalidState);
                };
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                Some(key)
            }
            Children::Array { .. } | Children::Names { .. } | Children::None => None,
        };
        work.set(host, budget, state.frame, Entry::Visit(visit))?;
        let Some(name) = name else {
            let context = pin!(context(host, budget, heap, work, state.source, visit)).await?;
            state.getter = false;
            return Ok(CallStep::Call {
                callee: state.reviver,
                receiver: Value::Object(visit.holder),
                args: Arguments::Three([
                    Value::String(visit.name),
                    visit.value,
                    Value::Object(context),
                ]),
                resume: state,
            });
        };
        let Value::Object(holder) = visit.value else {
            return Err(Fault::InvalidState);
        };
        let original = state.original_child(host, budget, work, visit.original, name)?;
        let child = Visit {
            holder,
            name,
            value: Value::Undefined,
            original,
            parent: Some(state.frame),
            children: Children::None,
        };
        state.frame = pin!(work.push(host, budget, Entry::Visit(child))).await?;
        read = Read::Get;
    }
}

/// The fresh context is first observable at the callback. Only a primitive
/// on an unchanged original path can carry the original source token.
async fn context<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &Work<H>,
    source: StringId,
    visit: Visit,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: JsonHost,
{
    let span = if let Some(original) = visit.original
        && !matches!(visit.value, Value::Object(_))
    {
        let Entry::Parsed(record) = work.read(original)? else {
            return Err(Fault::InvalidState);
        };
        Some(record.span())
    } else {
        None
    };
    let (slots, units) = if let Some(range) = &span {
        (
            4,
            range
                .len()
                .checked_add(SOURCE.len())
                .ok_or(Fault::Overflow)?,
        )
    } else {
        (1, 0)
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
    let context = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    if let Some(span) = span {
        let token = batch.create_string(host, budget, span.len(), |strings, dest, budget| {
            let text = strings
                .get(source)
                .and_then(|s| s.get(span))
                .ok_or(Fault::InvalidState)?;
            for (dst, src) in dest.iter_mut().zip(text) {
                budget.charge(host, Resource::Fuel, 1)?;
                *dst = *src;
            }
            Ok(text.len())
        })?;
        let key = PropertyKey::String(batch.intern_str(host, budget, SOURCE)?);
        if !batch.define(
            host,
            budget,
            context,
            key,
            Descriptor::data(Value::String(token)).into(),
        )? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(context)
}
