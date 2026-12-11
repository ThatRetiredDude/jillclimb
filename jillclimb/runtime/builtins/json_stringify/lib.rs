//! ECMA-262 JSON serialization. Visit guest properties once, then size
//! and write the resulting immutable text with a fallible sink.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, Strings};
use jillclimb_json_output::{Children, Content, Frame, Member, Part, Scalar, Walk};
use jillclimb_json_value::Item;
use jillclimb_json_work::{Context, Entry, JsonHost, JsonQuoting, JsonRecord, Work};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Next::Open(_, next) = self.0 {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Options(jillclimb_json_options::Resume),
    Member(jillclimb_json_value::Resume),
    Open(ObjectId, jillclimb_json_children::Resume),
}

enum Input {
    Read(Option<(jillclimb_json_value::Resume, Result<Value, Value>)>),
    Opened(ObjectId, Children),
}

/// The replacer list, followed by captured property names and one
/// part per emitted value or closing delimiter. Opening parts also
/// retain the active ancestor chain.
struct Plan<'a, H: JsonHost> {
    work: &'a mut Work<H>,
    walk: Walk,
}

impl<H: JsonHost> Plan<'_, H> {
    async fn advance(
        &mut self,
        context: &Context<'_, H>,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut input: Input,
    ) -> Result<CallStep<Resume>, Fault<H::Error>> {
        let host = context.host();
        loop {
            budget.charge_fuel(host, 1).await?;
            let (item, cursor) = match input {
                Input::Opened(object, cursor) => (Item::Object(object), Some(cursor)),
                Input::Read(pending) => {
                    let step = pin!(jillclimb_json_value::process(
                        context, budget, heap, self.work, &self.walk, pending
                    ))
                    .await?;
                    match step {
                        jillclimb_json_value::Step::Emit(item) => (item, None),
                        jillclimb_json_value::Step::Invoke(step) => {
                            return Ok(step.map_resume(|r| Resume(Next::Member(r))));
                        }
                    }
                }
            };
            if let Some(step) = pin!(self.append(host, budget, heap, item, cursor)).await? {
                return Ok(step);
            }
            if !pin!(self.next(host, budget, heap)).await? {
                return Ok(CallStep::Complete(
                    pin!(self.output(host, budget, heap)).await?,
                ));
            }
            input = Input::Read(None);
        }
    }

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

    fn cyclic(
        &self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
    ) -> Result<bool, Fault<H::Error>> {
        let mut ancestor = self.walk.parent;
        while let Some(position) = ancestor {
            budget.charge(host, Resource::Fuel, 1)?;
            let (_, frame) = self.frame(position)?;
            if frame.object == object {
                return Ok(true);
            }
            ancestor = frame.parent;
        }
        Ok(false)
    }

    async fn append(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        item: Item,
        cursor: Option<Children>,
    ) -> Result<Option<CallStep<Resume>>, Fault<H::Error>> {
        let key = if let Member::Property(_, key) = self.walk.member {
            Some(key)
        } else {
            None
        };
        let content = match item {
            Item::Omit if self.walk.parent.is_none() => {
                return Ok(Some(CallStep::Complete(BuiltinStep::Return(
                    Value::Undefined,
                ))));
            }
            Item::Omit if key.is_some() => return Ok(None),
            Item::Omit => Content::Scalar(Scalar::Null),
            Item::Scalar(scalar) => Content::Scalar(scalar),
            Item::Object(object) => {
                let cursor = if let Some(children) = cursor {
                    children
                } else {
                    if self.cyclic(host, budget, object)? {
                        let result = if self.work.callbacks() {
                            let error = pin!(
                                jillclimb_error_object::Diagnostic::Type("Cyclic object value")
                                    .create(host, budget, heap)
                            )
                            .await?;
                            BuiltinStep::Throw(Value::Object(error))
                        } else {
                            BuiltinStep::Error(ErrorKind::Type)
                        };
                        return Ok(Some(CallStep::Complete(result)));
                    }
                    let depth = match self.walk.parent {
                        None => 0,
                        Some(parent) => self
                            .frame(parent)?
                            .0
                            .depth
                            .checked_add(1)
                            .ok_or(Fault::Overflow)?,
                    };
                    if depth >= host.max_json_depth() {
                        return Ok(Some(CallStep::Complete(BuiltinStep::Error(
                            ErrorKind::Range,
                        ))));
                    }
                    let options = self.walk.options;
                    let list = options.list.map(|end| options.base..end);
                    let step = pin!(jillclimb_json_children::begin(
                        host, budget, heap, self.work, object, list
                    ))
                    .await?;
                    match step {
                        jillclimb_json_children::Step::Ready(children) => children,
                        jillclimb_json_children::Step::Invoke(step) => {
                            if !matches!(step, CallStep::Complete(_)) {
                                pin!(self.work.save_walk(host, budget, &self.walk)).await?;
                            }
                            return Ok(Some(step.map_resume(|r| Resume(Next::Open(object, r)))));
                        }
                    }
                };
                Content::Open(Frame {
                    parent: self.walk.parent,
                    object,
                    cursor,
                    populated: false,
                })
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
    async fn next(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
    ) -> Result<bool, Fault<H::Error>> {
        while let Some(position) = self.walk.parent {
            budget.charge_fuel(host, 1).await?;
            let (mut part, mut frame) = self.frame(position)?;
            let member = jillclimb_json_children::member(
                host,
                budget,
                heap,
                self.work,
                frame.object,
                &mut frame.cursor,
            )?;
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
        let quoting = host.json_quoting();
        let len = render(
            host,
            budget,
            self.parts()?,
            gap,
            heap.strings()?,
            quoting,
            None,
        )?;
        if u32::try_from(len).is_err() {
            return Ok(BuiltinStep::Error(ErrorKind::Range));
        }
        pin!(heap.reserve(host, budget, 1, len)).await?;
        let mut batch = heap.batch();
        let result = batch.create_string(host, budget, len, |strings, output, budget| {
            render(
                host,
                budget,
                self.parts()?,
                gap,
                strings,
                quoting,
                Some(output),
            )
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
    let (walk, input) = if let Some((Resume(Next::Open(object, next)), result)) = pending {
        // Keep the saved walk in place until all descriptor traps finish.
        let step = pin!(jillclimb_json_children::resume(
            host, budget, heap, next, result
        ))
        .await?;
        match step {
            jillclimb_json_children::Step::Ready(cursor) => {
                (work.pop_walk()?, Input::Opened(object, cursor))
            }
            jillclimb_json_children::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Next::Open(object, r))));
            }
        }
    } else if let Some((Resume(Next::Member(next)), result)) = pending {
        (work.pop_walk()?, Input::Read(Some((next, result))))
    } else {
        let args = if let Some((Resume(Next::Options(next)), result)) = pending {
            Some((next, result))
        } else {
            None
        };
        let prepared = pin!(jillclimb_json_options::prepare(
            context, budget, heap, work, call, args
        ))
        .await?;
        let options = match prepared {
            jillclimb_json_options::Step::Ready(options) => options,
            jillclimb_json_options::Step::Invoke(step) => {
                return Ok(step.map_resume(|r| Resume(Next::Options(r))));
            }
        };
        (
            Walk {
                options,
                parent: None,
                member: Member::Root(call.arg(0)),
            },
            Input::Read(None),
        )
    };
    let mut plan = Plan { work, walk };
    pin!(plan.advance(context, budget, heap, input)).await
}

fn render<H>(
    host: &H,
    budget: &mut Budget,
    parts: &[JsonRecord],
    gap: &[u16],
    strings: Strings<'_>,
    quoting: JsonQuoting,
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
        part.write(gap, strings, quoting, |unit| {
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
