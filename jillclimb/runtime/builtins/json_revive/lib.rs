//! ECMA-262 `InternalizeJSONProperty`. Read each member at visit time and
//! retain the value and original parse node across child callbacks.

#![no_std]

use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, Render, Strings};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_json_children::Child;
use jillclimb_json_work::{
    Children, Document, Edit, Entry, JsonHost, Key, Parent, Ticket, Visit, Work,
};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_property::Descriptor;
use jillclimb_proxy_trap::Reflect;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

const SOURCE: &str = "source";

/// No descriptor, guest borrow or native stack frame survives a call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    walk: Walk,
    after: After,
}

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: JsonHost,
    {
        if let After::Children(_, next) = self.after {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Walk {
    document: Document,
    source: StringId,
    reviver: ObjectId,
}

impl Walk {
    fn current<H>(&self, work: &Work<H>, frame: NonZeroUsize) -> Result<Visit, Fault<H::Error>>
    where
        H: JsonHost,
    {
        let Entry::Visit(visit) = work.read(frame.get())? else {
            return Err(Fault::InvalidState);
        };
        self.validate(frame, visit)
    }

    fn validate<E>(&self, frame: NonZeroUsize, visit: Visit) -> Result<Visit, Fault<E>> {
        if frame.get() < self.document.end()
            || visit
                .parent()
                .is_some_and(|p| p.frame().get() < self.document.end() || p.frame() >= frame)
            || visit.original().is_some_and(|p| !self.document.contains(p))
        {
            return Err(Fault::InvalidState);
        }
        Ok(visit)
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Get(NonZeroUsize, Option<Property>),
    Reviver(NonZeroUsize, Option<Property>),
    Children(Ticket, jillclimb_json_children::Resume),
    Write(NonZeroUsize, Property),
}

/// Only a non-root callback writes a property. Carry its destination
/// across the guest call and any following proxy dispatch. A same-sized
/// host scratch view may contain another visit at the same depth.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Property {
    holder: ObjectId,
    name: StringId,
    parent: Parent,
}

impl Property {
    fn of(visit: Visit) -> Option<Self> {
        Some(Self {
            holder: visit.holder(),
            name: visit.name(),
            parent: visit.parent()?,
        })
    }
}

enum Read {
    Get(Option<Parent>),
    Got(Value, Option<Property>),
    Enumerated(Ticket, Children),
    Next(Property),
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
    heap: &mut jillclimb_json_work::ParseHeap<jillclimb_heap::Batch<'_, H>>,
    work: &mut Work<H>,
    document: Document,
    source: StringId,
    reviver: ObjectId,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let visit = work.root_visit(host, budget, heap, document)?;
    let frame = pin!(work.push(host, budget, Edit::Visit(visit))).await?;
    let frame = NonZeroUsize::new(frame).ok_or(Fault::InvalidState)?;
    let walk = Walk {
        document,
        source,
        reviver,
    };
    pin!(advance(
        host,
        budget,
        heap,
        work,
        walk,
        frame,
        Read::Get(None)
    ))
    .await
}

pub async fn resume<H>(
    host: &H,
    guard: &mut jillclimb_json_work::Guard<'_, H>,
    state: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let (budget, heap, work) = guard.split();
    let Resume { walk, after } = state;
    let (frame, read) = if let After::Children(ticket, next) = after {
        // A suspended enumeration owns a key frame. Forward throws and
        // cancellations to it before any operation that could fail.
        let step = pin!(jillclimb_json_children::resume(
            host, budget, heap, next, result
        ))
        .await?;
        match step {
            jillclimb_json_children::Step::Ready(children) => {
                // A proxy enumeration parks before any names are appended.
                // The sealed suffix ends at the record bound to this reply.
                let frame = work
                    .end()
                    .checked_sub(1)
                    .and_then(NonZeroUsize::new)
                    .filter(|p| p.get() >= walk.document.end())
                    .ok_or(Fault::InvalidState)?;
                (frame, Read::Enumerated(ticket, children))
            }
            jillclimb_json_children::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume {
                    after: After::Children(ticket, r),
                    walk,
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
        if let After::Get(frame, property) = after {
            (frame, Read::Got(value, property))
        } else {
            let (frame, property) = match after {
                After::Reviver(frame, property) => (frame, property),
                After::Write(frame, property) => (frame, Some(property)),
                After::Get(..) | After::Children(..) => return Err(Fault::InvalidState),
            };
            if Property::of(walk.current(work, frame)?) != property {
                return Err(Fault::InvalidState);
            }
            let Some(property) = property else {
                return Ok(CallStep::Complete(BuiltinStep::Return(value)));
            };
            // The parent must still select this child before an escaped
            // holder can be edited or a proxy dispatched.
            property.parent.read(work, property.holder)?;
            if matches!(after, After::Write(..)) {
                if !matches!(value, Value::Boolean(_)) {
                    return Err(Fault::InvalidState);
                }
            } else if let Some(step) = pin!(write(host, budget, heap, property, value)).await? {
                return Ok(step.map_resume(|()| Resume {
                    after: After::Write(frame, property),
                    walk,
                }));
            }
            work.truncate(budget, frame.get())?;
            (property.parent.frame(), Read::Next(property))
        }
    };
    pin!(advance(host, budget, heap, work, walk, frame, read)).await
}

/// Both internal methods may return false without throwing,
/// including a non-configurable member on a sealed holder.
async fn write<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    property: Property,
    value: Value,
) -> Result<Option<CallStep<()>>, Fault<H::Error>>
where
    H: JsonHost,
{
    let key = PropertyKey::String(property.name);
    if jillclimb_descriptor_value::requires_dispatch(heap.kind(property.holder)?) {
        let step = if let Value::Undefined = value {
            jillclimb_proxy_trap::reflect(
                heap,
                property.holder,
                Reflect::DeleteProperty(PropertyKey::String(property.name).into()),
                (),
            )?
        } else {
            pin!(jillclimb_descriptor_value::request(
                host,
                budget,
                heap,
                property.holder,
                key,
                Descriptor::data(value).into(),
                ()
            ))
            .await?
        };
        return Ok(Some(step));
    }
    if let Value::Undefined = value {
        heap.delete(host, budget, property.holder, key)?;
    } else {
        if heap.extensible(property.holder)?
            && heap.own(host, budget, property.holder, key)?.is_none()
        {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
        }
        heap.define(
            host,
            budget,
            property.holder,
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
    walk: Walk,
    mut frame: NonZeroUsize,
    mut read: Read,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        let mut branch = None;
        let mut visit = if let Read::Enumerated(ticket, children) = read {
            let Entry::Enumerating(record) = work.read(frame.get())? else {
                return Err(Fault::InvalidState);
            };
            let (visit, object) = record.finish(ticket)?;
            branch = Some((object, children));
            visit
        } else if let Read::Next(property) = read {
            let (visit, children) = property.parent.read(work, property.holder)?;
            branch = Some((property.holder, children));
            walk.validate(frame, visit)?
        } else {
            walk.current(work, frame)?
        };
        let value = match read {
            Read::Next(_) | Read::Enumerated(..) => None,
            Read::Got(value, expected) => {
                if Property::of(visit) != expected {
                    return Err(Fault::InvalidState);
                }
                Some(value)
            }
            Read::Get(expected) => {
                if visit.parent() != expected {
                    return Err(Fault::InvalidState);
                }
                let step = jillclimb_proxy_trap::read_key(
                    host,
                    budget,
                    heap,
                    visit.holder(),
                    PropertyKey::String(visit.name()),
                    Value::Object(visit.holder()),
                )?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|()| Resume {
                        walk,
                        after: After::Get(frame, Property::of(visit)),
                    }));
                };
                Some(value)
            }
        };
        let mut span = None;
        if let Some(value) = value {
            if let Some(index) = visit.original() {
                let original = work.original(walk.document, index)?;
                if !original.initial().same_value(value) {
                    visit.forget_original();
                } else if !matches!(value, Value::Object(_)) {
                    span = Some(original.span());
                }
            }
            if let Value::Object(object) = value {
                // Revivers can replace a later member with a new
                // container that was absent during parse preflight.
                if visit.depth() >= host.max_json_depth() {
                    return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
                }
                let step = pin!(jillclimb_json_children::begin(
                    host, budget, heap, work, object, None
                ))
                .await?;
                match step {
                    jillclimb_json_children::Step::Ready(children) => {
                        branch = Some((object, children))
                    }
                    jillclimb_json_children::Step::Invoke(step) => {
                        let pending = work.enumerate(host, budget, frame.get(), visit, object);
                        let ticket = match pending {
                            Ok(ticket) => ticket,
                            Err(error) => {
                                if let CallStep::Call { resume, .. }
                                | CallStep::Forward { resume, .. } = step
                                {
                                    resume.abandon(budget, heap)?;
                                }
                                return Err(error);
                            }
                        };
                        return Ok(step.map_resume(|r| Resume {
                            after: After::Children(ticket, r),
                            walk,
                        }));
                    }
                }
            }
        }
        let (value, child) = if let Some((object, mut children)) = branch {
            let child = jillclimb_json_children::member(host, budget, heap, work, &mut children)?;
            let name = match child {
                Some(Child::Element(index)) => {
                    Some(pin!(jillclimb_array_like::index_key(host, budget, heap, index)).await?)
                }
                Some(Child::Property(Key::Name(id))) => Some(id),
                // Revivers never use a replacer list. Reject a mismatched
                // record returned by host scratch storage.
                Some(Child::Property(Key::Inline(_))) => return Err(Fault::InvalidState),
                None => None,
            };
            (
                Value::Object(object),
                name.map(|name| (object, name, children)),
            )
        } else {
            // Read::Next requires an open container in host storage.
            (value.ok_or(Fault::InvalidState)?, None)
        };
        let Some((holder, name, children)) = child else {
            work.set(host, budget, frame.get(), Edit::Visit(visit))?;
            let context = pin!(context(host, budget, heap, walk.source, span)).await?;
            return Ok(CallStep::Call {
                callee: walk.reviver,
                receiver: Value::Object(visit.holder()),
                args: Arguments::Three([
                    Value::String(visit.name()),
                    value,
                    Value::Object(context),
                ]),
                resume: Resume {
                    walk,
                    after: After::Reviver(frame, Property::of(visit)),
                },
            });
        };
        let parent = work.park(host, budget, frame, visit, holder, children)?;
        let original =
            pin!(work.original_child(host, budget, walk.document, visit.original(), name)).await?;
        let depth = visit.depth().checked_add(1).ok_or(Fault::Overflow)?;
        let child = Visit::new(depth, holder, name, original, Some(parent));
        let next = pin!(work.push(host, budget, Edit::Visit(child))).await?;
        frame = NonZeroUsize::new(next).ok_or(Fault::InvalidState)?;
        read = Read::Get(Some(parent));
    }
}

/// The fresh context is first observable at the callback. Only a primitive
/// on an unchanged original path can carry the original source token.
async fn context<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    source: StringId,
    span: Option<Range<usize>>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: JsonHost,
{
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
