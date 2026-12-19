//! ECMA-262 JSON serialization. Visit guest properties once, then size
//! and write the resulting immutable text with a fallible sink.
#![no_std]

use core::ops::ControlFlow;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Request};
use jillclimb_heap::{Heap, HeapHost, Render, Strings};
use jillclimb_json_output::{
    Children, Content, Frame, FrameCursor, FrameIndex, Member, Output, Part, Scalar, Walk,
};
use jillclimb_json_value::Item;
use jillclimb_json_work::{Context, Edit, Entries, Entry, JsonHost, SavedWalk, Work};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

impl Resume {
    pub fn abandon<H>(self, budget: &mut Budget, heap: &mut Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        if let Next::Open(_, _, next) = self.0 {
            next.abandon(budget, heap)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Options(jillclimb_json_options::Resume),
    Member(jillclimb_json_value::Resume),
    Open(ObjectId, SavedWalk, jillclimb_json_children::Resume),
}

enum Start<'a> {
    Options(Request<'a, jillclimb_json_options::Resume>),
    Walk(Walk, Input),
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
    ) -> Result<ControlFlow<CallStep<Resume>>, Fault<H::Error>> {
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
                            return Ok(ControlFlow::Break(
                                step.map_resume(|r| Resume(Next::Member(r))),
                            ));
                        }
                    }
                }
            };
            let next = match pin!(self.append(host, budget, heap, item, cursor)).await? {
                ControlFlow::Break(step) => return Ok(ControlFlow::Break(step)),
                ControlFlow::Continue(cursor) => cursor,
            };
            if !pin!(self.next(host, budget, heap, next)).await? {
                return Ok(ControlFlow::Continue(()));
            }
            input = Input::Read(None);
        }
    }

    fn parts(&self) -> Result<Entries<'_>, Fault<H::Error>> {
        let options = &self.walk.options;
        self.work.entries(options.parts()..self.work.end())
    }

    fn frame(&self, index: FrameIndex) -> Result<(Part, Frame), Fault<H::Error>> {
        let position = index.get();
        let Entry::Part(part) = self.work.read(position)? else {
            return Err(Fault::InvalidState);
        };
        let Content::Open(frame) = part.content else {
            return Err(Fault::InvalidState);
        };
        if position < self.walk.options.base()
            || frame.parent.is_some_and(|p| p.index().get() >= position)
        {
            return Err(Fault::InvalidState);
        }
        Ok((part, frame))
    }

    fn current(&self, parent: FrameIndex) -> Result<(usize, FrameCursor), Fault<H::Error>> {
        let (part, frame) = self.frame(parent)?;
        if !frame.admits(self.walk.member) {
            return Err(Fault::InvalidState);
        }
        Ok((
            part.depth.checked_add(1).ok_or(Fault::Overflow)?,
            frame.at(parent).ok_or(Fault::Overflow)?,
        ))
    }

    /// An earlier version of an opener still belongs to the same
    /// invocation and slot. Check its saved cursor when reading it back.
    fn restore(&self, expected: FrameCursor) -> Result<(Part, Frame), Fault<H::Error>> {
        let (part, frame) = self.frame(expected.index())?;
        if !expected.admits(&frame) {
            return Err(Fault::InvalidState);
        }
        Ok((part, frame))
    }

    fn cyclic(
        &self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
        mut ancestor: Option<FrameCursor>,
    ) -> Result<bool, Fault<H::Error>> {
        while let Some(position) = ancestor {
            budget.charge(host, Resource::Fuel, 1)?;
            let (_, frame) = self.restore(position)?;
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
    ) -> Result<Appended, Fault<H::Error>> {
        let key = if let Member::Property(_, key, _) = self.walk.member {
            Some(key)
        } else {
            None
        };
        let (depth, parent) = if let Some(index) = self.walk.parent {
            let (depth, selected) = self.current(index)?;
            (depth, Some(selected))
        } else {
            (0, None)
        };
        let content = match item {
            Item::Omit if self.walk.parent.is_none() => {
                return Ok(ControlFlow::Break(CallStep::Complete(BuiltinStep::Return(
                    Value::Undefined,
                ))));
            }
            Item::Omit if key.is_some() => {
                return Ok(ControlFlow::Continue(parent));
            }
            Item::Omit => Content::Scalar(Scalar::Null),
            Item::Scalar(scalar) => Content::Scalar(scalar),
            Item::Object(object) => {
                let cursor = if let Some(children) = cursor {
                    children
                } else {
                    if self.cyclic(host, budget, object, parent)? {
                        let result = if self.work.callbacks() {
                            let error = pin!(
                                jillclimb_error_object::Diagnostic::Type(
                                    "JSON.stringify: cyclic object"
                                )
                                .create(host, budget, heap)
                            )
                            .await?;
                            BuiltinStep::Throw(Value::Object(error))
                        } else {
                            BuiltinStep::Error(ErrorKind::Type)
                        };
                        return Ok(ControlFlow::Break(CallStep::Complete(result)));
                    }
                    if depth >= host.max_json_depth() {
                        return Ok(ControlFlow::Break(CallStep::Complete(BuiltinStep::Error(
                            ErrorKind::Range,
                        ))));
                    }
                    let options = self.walk.options;
                    let list = options.list();
                    let step = pin!(jillclimb_json_children::begin(
                        host, budget, heap, self.work, object, list
                    ))
                    .await?;
                    match step {
                        jillclimb_json_children::Step::Ready(children) => children,
                        jillclimb_json_children::Step::Invoke(step) => {
                            if let CallStep::Complete(result) = step {
                                return Ok(ControlFlow::Break(CallStep::Complete(result)));
                            }
                            let saved = pin!(self.work.save_walk(host, budget, &self.walk)).await?;
                            return Ok(ControlFlow::Break(
                                step.map_resume(|r| Resume(Next::Open(object, saved, r))),
                            ));
                        }
                    }
                };
                Content::Open(Frame {
                    parent,
                    object,
                    cursor,
                })
            }
        };
        let part = Part {
            depth,
            key,
            content,
        };
        let position = pin!(self.work.push(host, budget, Edit::Part(part))).await?;
        let next = if let Content::Open(frame) = content {
            let index = FrameIndex::new(position).ok_or(Fault::Overflow)?;
            Some(frame.at(index).ok_or(Fault::Overflow)?)
        } else {
            parent
        };
        Ok(ControlFlow::Continue(next))
    }

    /// Advance through recorded keys, closing finished ancestors until
    /// either another live property read is required or the walk ends.
    async fn next(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        mut next: Option<FrameCursor>,
    ) -> Result<bool, Fault<H::Error>> {
        while let Some(expected) = next {
            let position = expected.index();
            budget.charge_fuel(host, 1).await?;
            let (mut part, mut frame) = self.restore(expected)?;
            let member =
                jillclimb_json_children::member(host, budget, heap, self.work, &mut frame.cursor)?;
            if let Some(member) = member {
                part.content = Content::Open(frame);
                self.work
                    .set(host, budget, position.get(), Edit::Part(part))?;
                self.walk.parent = Some(position);
                self.walk.member = member.of(&frame).ok_or(Fault::InvalidState)?;
                return Ok(true);
            }
            let close = Part {
                depth: part.depth,
                key: None,
                content: Content::Close {
                    array: frame.array(),
                },
            };
            pin!(self.work.push(host, budget, Edit::Part(close))).await?;
            next = frame.parent;
        }
        Ok(false)
    }
}

type Appended = ControlFlow<CallStep<Resume>, Option<FrameCursor>>;

#[derive(Clone, Copy)]
struct Document<'a> {
    parts: Entries<'a>,
    gap: &'a [u16],
}

impl<H> Render<H> for Document<'_>
where
    H: HeapHost,
{
    async fn render(
        self,
        host: &H,
        budget: &mut Budget,
        strings: Strings<'_>,
        output: Option<&mut [u16]>,
    ) -> Result<usize, Fault<H::Error>> {
        let mut out = Output::new(host, budget, output);
        for record in self.parts.iter() {
            out.step().await?;
            match record? {
                Entry::Key(_) => {}
                Entry::Part(part) => pin!(part.write(self.gap, strings, &mut out)).await?,
                Entry::Empty
                | Entry::Parsed(_)
                | Entry::Original(_)
                | Entry::Enumerating(_)
                | Entry::Visit(_)
                | Entry::Parked(_)
                | Entry::Walk(_) => {
                    return Err(Fault::InvalidState);
                }
            }
        }
        Ok(out.written())
    }
}

pub async fn stringify<H>(
    context: &Context<'_, H>,
    guard: &mut jillclimb_json_work::Guard<'_, H>,
    request: Request<'_, Resume>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    // Release the traversal poll frames before validating and rendering raw JSON.
    let (walk, input) = match pin!(prepare(context, guard, request)).await {
        Ok(ControlFlow::Break(step)) => return Ok(step),
        Ok(ControlFlow::Continue(ready)) => ready,
        Err(error) => return Err(error),
    };
    let host = context.host();
    let (budget, heap, work) = guard.split();
    let mut plan = Plan { work, walk };
    if let ControlFlow::Break(step) = pin!(plan.advance(context, budget, heap, input)).await? {
        return Ok(step);
    }
    let document = Document {
        parts: plan.parts()?,
        gap: plan.walk.options.gap.units()?,
    };
    let len = pin!(document.render(host, budget, heap.strings()?, None)).await?;
    if u32::try_from(len).is_err() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
    }
    pin!(heap.reserve(host, budget, 1, len)).await?;
    let mut batch = heap.batch();
    let result = pin!(batch.create_string_async(host, budget, len, document)).await?;
    plan.work.truncate(budget, plan.walk.options.base())?;
    budget.check(host)?;
    batch.commit();
    Ok(CallStep::Complete(BuiltinStep::Return(Value::String(
        result,
    ))))
}

async fn prepare<H>(
    context: &Context<'_, H>,
    guard: &mut jillclimb_json_work::Guard<'_, H>,
    request: Request<'_, Resume>,
) -> Result<ControlFlow<CallStep<Resume>, (Walk, Input)>, Fault<H::Error>>
where
    H: JsonHost,
{
    guard.check_context(context)?;
    let (budget, heap, work) = guard.split();
    let host = context.host();
    let start = match request {
        Request::Begin(call) => Start::Options(Request::Begin(call)),
        Request::Resume(Resume(Next::Options(next)), result) => {
            Start::Options(Request::Resume(next, result))
        }
        Request::Resume(Resume(Next::Open(object, saved, next)), result) => {
            // Keep the saved walk in place until all descriptor traps finish.
            let step = pin!(jillclimb_json_children::resume(
                host, budget, heap, next, result
            ))
            .await?;
            match step {
                jillclimb_json_children::Step::Ready(cursor) => {
                    Start::Walk(work.pop_walk(saved)?, Input::Opened(object, cursor))
                }
                jillclimb_json_children::Step::Invoke(step) => {
                    return Ok(ControlFlow::Break(
                        step.map_resume(|r| Resume(Next::Open(object, saved, r))),
                    ));
                }
            }
        }
        Request::Resume(Resume(Next::Member(next)), result) => Start::Walk(
            work.pop_walk(next.saved())?,
            Input::Read(Some((next, result))),
        ),
    };
    let (walk, input) = match start {
        Start::Walk(walk, input) => (walk, input),
        Start::Options(options) => {
            let prepared = pin!(jillclimb_json_options::prepare(context, guard, options)).await?;
            let (options, root) = match prepared {
                jillclimb_json_options::Step::Ready(options, root) => (options, root),
                jillclimb_json_options::Step::Invoke(step) => {
                    return Ok(ControlFlow::Break(
                        step.map_resume(|r| Resume(Next::Options(r))),
                    ));
                }
            };
            (
                Walk {
                    options,
                    parent: None,
                    member: Member::Root(root),
                },
                Input::Read(None),
            )
        }
    };
    Ok(ControlFlow::Continue((walk, input)))
}
