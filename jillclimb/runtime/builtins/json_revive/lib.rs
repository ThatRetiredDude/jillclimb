//! ECMA-262 `InternalizeJSONProperty`. Read each member at visit time and
//! retain the value and original parse node across child callbacks.

#![no_std]

use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, Render, Strings};
use jillclimb_intrinsic::{Intrinsic, ReflectMethod};
use jillclimb_json_output::Member;
use jillclimb_json_work::{Children, Entry, JsonHost, Key, Visit, Work};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const SOURCE: &str = "source";

/// No descriptor, guest borrow or native stack frame survives a call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    base: usize,
    frame: usize,
    source: StringId,
    reviver: ObjectId,
    after: After,
}

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: JsonHost,
    {
        if let After::Children(next) = self.after {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }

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

    async fn original_child<H>(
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
            budget.charge_fuel(host, 1).await?;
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

#[derive(Clone, Copy, Debug)]
enum After {
    Get,
    Reviver,
    Children(jillclimb_json_children::Resume),
    Write,
}

enum Read {
    Get,
    Got(Value),
    Next,
}

// This spelling is observable as context.source, including the original
// quotes and escapes, not the decoded value.
struct Token {
    source: StringId,
    span: Range<usize>,
}

impl<H: Host> Render<H> for Token {
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let text = strings
            .get(self.source)
            .and_then(|s| s.get(self.span))
            .ok_or(Fault::InvalidState)?;
        if let Some(dest) = output {
            pin!(jillclimb_heap::copy_funded(host, budget, text, dest)).await?;
        }
        Ok(text.len())
    }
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
    let (holder, name) = jillclimb_json_work::holder(host, budget, heap, root.value.initial)?;
    let visit = Visit {
        depth: 0,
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
        after: After::Reviver,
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
    let read = if let After::Children(next) = state.after {
        // A suspended enumeration owns a key frame. Forward throws and
        // cancellations to it before any operation that could fail.
        let step = pin!(jillclimb_json_children::resume(
            host, budget, heap, next, result
        ))
        .await?;
        match step {
            jillclimb_json_children::Step::Ready(children) => {
                let mut visit = state.current(work)?;
                visit.children = children;
                work.set(host, budget, state.frame, Entry::Visit(visit))?;
                Read::Next
            }
            jillclimb_json_children::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume {
                    after: After::Children(r),
                    ..state
                }));
            }
        }
    } else {
        budget.charge_fuel(host, 1).await?;
        let value = match result {
            Ok(value) => value,
            Err(reason) => {
                heap.check_value(reason)?;
                return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
            }
        };
        heap.check_value(value)?;
        if matches!(state.after, After::Get) {
            Read::Got(value)
        } else {
            let visit = state.current(work)?;
            let Some(parent) = visit.parent else {
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            };
            if matches!(state.after, After::Write) {
                if !matches!(value, Value::Boolean(_)) {
                    return Err(Fault::InvalidState);
                }
            } else if let Some(step) = pin!(write(host, budget, heap, visit, value)).await? {
                return Ok(step.map_resume(|()| Resume {
                    after: After::Write,
                    ..state
                }));
            }
            work.truncate(budget, state.frame)?;
            state.frame = parent;
            Read::Next
        }
    };
    pin!(advance(host, budget, heap, work, state, read)).await
}

/// Both internal methods may return false without throwing,
/// including a non-configurable member on a sealed holder.
async fn write<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    visit: Visit,
    value: Value,
) -> Result<Option<CallStep<()>>, Fault<H::Error>>
where
    H: JsonHost,
{
    let key = PropertyKey::String(visit.name);
    if jillclimb_descriptor_value::requires_dispatch(heap.kind(visit.holder)?) {
        let step = if let Value::Undefined = value {
            jillclimb_proxy_trap::reflect(
                heap,
                ReflectMethod::DeleteProperty,
                Arguments::Two([Value::Object(visit.holder), Value::String(visit.name)]),
                (),
            )?
        } else {
            pin!(jillclimb_descriptor_value::request(
                host,
                budget,
                heap,
                visit.holder,
                key,
                Descriptor::data(value).into(),
                ()
            ))
            .await?
        };
        return Ok(Some(step));
    }
    if let Value::Undefined = value {
        heap.delete(host, budget, visit.holder, key)?;
    } else {
        if heap.extensible(visit.holder)? && heap.own(host, budget, visit.holder, key)?.is_none() {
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
    Ok(None)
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
        budget.charge_fuel(host, 1).await?;
        let mut visit = state.current(work)?;
        let value = match read {
            Read::Next => None,
            Read::Got(value) => Some(value),
            Read::Get => {
                let step = jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    visit.holder,
                    PropertyKey::String(visit.name),
                    Value::Object(visit.holder),
                )?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    state.after = After::Get;
                    return Ok(step.map_resume(|()| state));
                };
                Some(value)
            }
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
                // Revivers can replace a later member with a new
                // container that was absent during parse preflight.
                if visit.depth >= host.max_json_depth() {
                    return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
                }
                let step = pin!(jillclimb_json_children::begin(
                    host, budget, heap, work, object, None
                ))
                .await?;
                match step {
                    jillclimb_json_children::Step::Ready(children) => visit.children = children,
                    jillclimb_json_children::Step::Invoke(step) => {
                        work.set(host, budget, state.frame, Entry::Visit(visit))?;
                        return Ok(step.map_resume(|r| Resume {
                            after: After::Children(r),
                            ..state
                        }));
                    }
                }
            }
        }
        let name = if let Value::Object(object) = visit.value {
            match jillclimb_json_children::member(
                host,
                budget,
                heap,
                work,
                object,
                &mut visit.children,
            )? {
                Some(Member::Element(_, index)) => {
                    Some(pin!(jillclimb_array_like::index_key(host, budget, heap, index)).await?)
                }
                Some(Member::Property(_, Key::Name(id))) => Some(id),
                Some(Member::Root(_) | Member::Property(_, Key::Inline(_))) => {
                    return Err(Fault::InvalidState);
                }
                None => None,
            }
        } else {
            None
        };
        work.set(host, budget, state.frame, Entry::Visit(visit))?;
        let Some(name) = name else {
            let context = pin!(context(host, budget, heap, work, state.source, visit)).await?;
            state.after = After::Reviver;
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
        let original = pin!(state.original_child(host, budget, work, visit.original, name)).await?;
        let child = Visit {
            depth: visit.depth.checked_add(1).ok_or(Fault::Overflow)?,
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
        let token =
            pin!(batch.create_string_async(host, budget, span.len(), Token { source, span }))
                .await?;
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
