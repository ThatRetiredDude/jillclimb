//! ECMA-262 JSON serialization. Visit guest properties once, then size
//! and write the resulting immutable text with a fallible sink.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind, Strings};
use json_output::{Children, Content, Frame, Member, Part, Scalar, Walk};
use json_value::Item;
use json_work::{Context, Entry, JsonHost, JsonRecord, Work};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Options(json_options::Resume),
    Member(json_value::Resume),
}

/// The replacer list, followed by captured property names and one
/// part per emitted value or closing delimiter. Opening parts also
/// retain the active ancestor chain.
struct Plan<'a, H: JsonHost> {
    work: &'a mut Work<H>,
    walk: Walk,
}

impl<H: JsonHost> Plan<'_, H> {
    fn parts(&self) -> Result<&[JsonRecord], Fault<H::Error>> {
        let options = &self.walk.options;
        self.work
            .records(options.list.unwrap_or(options.base)..self.work.end())
    }

    fn frame(&self, position: usize) -> Result<(Part, Frame), Fault<H::Error>> {
        let Entry::Part(part) = self.work.read(position)? else {
            return Err(Fault::InvalidState);
        };
        let Content::Open(frame) = part.content else {
            return Err(Fault::InvalidState);
        };
        if position < self.walk.options.base || frame.parent.is_some_and(|p| p >= position) {
            return Err(Fault::InvalidState);
        }
        Ok((part, frame))
    }

    async fn open(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        object: ObjectId,
    ) -> Result<Option<Frame>, Fault<H::Error>> {
        let parent = self.walk.parent;
        let mut ancestor = parent;
        while let Some(position) = ancestor {
            budget.charge(host, Resource::Fuel, 1)?;
            let (_, frame) = self.frame(position)?;
            if frame.object == object {
                return Ok(None);
            }
            ancestor = frame.parent;
        }
        let cursor = if let ObjectKind::Array { length, .. } = heap.kind(object)? {
            Children::Array {
                next: 0,
                end: usize::try_from(length).map_err(|_| Fault::Overflow)?,
            }
        } else if let Some(end) = self.walk.options.list {
            Children::Names {
                next: self.walk.options.base,
                end,
            }
        } else {
            let keys = pin!(self.work.names(host, budget, heap, object)).await?;
            Children::Names {
                next: keys.start,
                end: keys.end,
            }
        };
        Ok(Some(Frame {
            parent,
            object,
            cursor,
            populated: false,
        }))
    }

    async fn append(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        item: Item,
    ) -> Result<Option<BuiltinStep>, Fault<H::Error>> {
        let key = if let Member::Property(_, key) = self.walk.member {
            Some(key)
        } else {
            None
        };
        let content = match item {
            Item::Omit if self.walk.parent.is_none() => {
                return Ok(Some(BuiltinStep::Return(Value::Undefined)));
            }
            Item::Omit if key.is_some() => return Ok(None),
            Item::Omit => Content::Scalar(Scalar::Null),
            Item::Scalar(scalar) => Content::Scalar(scalar),
            Item::Object(id) => {
                let Some(frame) = pin!(self.open(host, budget, heap, id)).await? else {
                    return Ok(Some(BuiltinStep::Error(ErrorKind::Type)));
                };
                Content::Open(frame)
            }
        };
        let (depth, comma) = if let Some(parent) = self.walk.parent {
            let (mut part, mut frame) = self.frame(parent)?;
            let comma = frame.populated;
            frame.populated = true;
            part.content = Content::Open(frame);
            self.work.set(host, budget, parent, Entry::Part(part))?;
            (part.depth.checked_add(1).ok_or(Fault::Overflow)?, comma)
        } else {
            (0, false)
        };
        let part = Part {
            depth,
            key,
            comma,
            content,
        };
        let position = pin!(self.work.push(host, budget, Entry::Part(part))).await?;
        if matches!(content, Content::Open(_)) {
            self.walk.parent = Some(position);
        }
        Ok(None)
    }

    /// Advance through recorded keys, closing finished ancestors until
    /// either another live property read is required or the walk ends.
    async fn next(&mut self, host: &H, budget: &mut Budget) -> Result<bool, Fault<H::Error>> {
        while let Some(position) = self.walk.parent {
            budget.charge(host, Resource::Fuel, 1)?;
            let (mut part, mut frame) = self.frame(position)?;
            let member = match &mut frame.cursor {
                Children::Array { next, end } if *next < *end => {
                    let member = Member::Element(frame.object, *next);
                    *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                    Some(member)
                }
                Children::Names { next, end } if *next < *end => {
                    let Entry::Key(key) = self.work.read(*next)? else {
                        return Err(Fault::InvalidState);
                    };
                    *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                    Some(Member::Property(frame.object, key))
                }
                Children::None => return Err(Fault::InvalidState),
                Children::Array { .. } | Children::Names { .. } => None,
            };
            if let Some(member) = member {
                part.content = Content::Open(frame);
                self.work.set(host, budget, position, Entry::Part(part))?;
                self.walk.member = member;
                return Ok(true);
            }
            let close = Part {
                depth: part.depth,
                key: None,
                comma: false,
                content: Content::Close {
                    array: frame.array(),
                    populated: frame.populated,
                },
            };
            pin!(self.work.push(host, budget, Entry::Part(close))).await?;
            self.walk.parent = frame.parent;
        }
        Ok(false)
    }

    async fn output(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<BuiltinStep, Fault<H::Error>> {
        let gap = self.walk.options.gap.units()?;
        let len = render(host, budget, self.parts()?, gap, heap.strings()?, None)?;
        pin!(heap.reserve(host, budget, 1, len)).await?;
        let mut batch = heap.batch();
        let result = batch.create_string(host, budget, len, |strings, output, budget| {
            render(host, budget, self.parts()?, gap, strings, Some(output))
        })?;
        self.work.truncate(budget, self.walk.options.base)?;
        budget.check(host)?;
        batch.commit();
        Ok(BuiltinStep::Return(Value::String(result)))
    }
}

pub async fn stringify<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    call: Call<'_>,
    pending: Option<(Resume, Result<Value, Value>)>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let (walk, mut input) = if let Some((Resume(Next::Member(next)), result)) = pending {
        (work.pop_walk()?, Some((next, result)))
    } else {
        let args = if let Some((Resume(Next::Options(next)), result)) = pending {
            Some((next, result))
        } else {
            None
        };
        let prepared = pin!(json_options::prepare(
            context, budget, heap, work, call, args
        ))
        .await?;
        let options = match prepared {
            json_options::Step::Ready(options) => options,
            json_options::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Next::Options(r))));
            }
        };
        (
            Walk {
                options,
                parent: None,
                member: Member::Root(call.arg(0)),
            },
            None,
        )
    };
    let mut plan = Plan { work, walk };
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let step = pin!(json_value::process(
            context,
            budget,
            heap,
            plan.work,
            &plan.walk,
            input.take()
        ))
        .await?;
        let item = match step {
            json_value::Step::Emit(item) => item,
            json_value::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Next::Member(r))));
            }
        };
        if let Some(outcome) = pin!(plan.append(host, budget, heap, item)).await? {
            return Ok(CallStep::Complete(outcome));
        }
        if !pin!(plan.next(host, budget)).await? {
            return Ok(CallStep::Complete(
                pin!(plan.output(host, budget, heap)).await?,
            ));
        }
    }
}

fn render<H>(
    host: &H,
    budget: &mut Budget,
    parts: &[JsonRecord],
    gap: &[u16],
    strings: Strings<'_>,
    mut output: Option<&mut [u16]>,
) -> Result<usize, Fault<H::Error>>
where
    H: HeapHost,
{
    let mut written = 0usize;
    for record in parts {
        budget.charge(host, Resource::Fuel, 1)?;
        let entry = record.entry();
        if matches!(entry, Entry::Key(_)) {
            continue;
        }
        let Entry::Part(part) = entry else {
            return Err(Fault::InvalidState);
        };
        part.write(gap, strings, |unit| {
            budget.charge(host, Resource::Fuel, 1)?;
            if let Some(ref mut output) = output {
                *output.get_mut(written).ok_or(Fault::Capacity)? = unit;
            }
            written = written.checked_add(1).ok_or(Fault::Overflow)?;
            Ok(())
        })?;
    }
    Ok(written)
}
