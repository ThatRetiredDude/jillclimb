//! ECMA-262 JSON serialization. Size and write the same text with a fallible
//! sink. The second pass reads only immutable values and cannot run guest code.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use array_like::element;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, HeapHost, ObjectKind, Strings};
use intrinsic::Intrinsic;
use json_output::{Content, Cursor, Frame, Key, Part, Scalar};
use json_work::{Entry, JsonHost, JsonRecord, Work};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, StringId, Value};

pub use json_options::Resume;

enum Item {
    Scalar(Scalar),
    Object(ObjectId),
    Omit,
    TypeError,
}

/// The replacer's ordered property list, followed by one part for each
/// emitted value or closing delimiter. Opening records double as the stack.
struct Plan<'a, H: JsonHost> {
    work: &'a mut Work<H>,
    base: usize,
    list: Option<usize>,
}

impl<H: JsonHost> Plan<'_, H> {
    fn parts(&self) -> Result<&[JsonRecord], Fault<H::Error>> {
        self.work
            .records(self.list.unwrap_or(self.base)..self.work.end())
    }

    fn frame(&self, position: usize) -> Result<(usize, Frame), Fault<H::Error>> {
        let Entry::Part(Part {
            depth,
            content: Content::Open(frame),
            ..
        }) = self.work.read(position)?
        else {
            return Err(Fault::InvalidState);
        };
        if position < self.base || frame.parent.is_some_and(|p| p >= position) {
            return Err(Fault::InvalidState);
        }
        Ok((depth, frame))
    }

    fn update(
        &mut self,
        host: &H,
        budget: &mut Budget,
        position: usize,
        frame: Frame,
    ) -> Result<(), Fault<H::Error>> {
        let Entry::Part(mut part) = self.work.read(position)? else {
            return Err(Fault::InvalidState);
        };
        part.content = Content::Open(frame);
        self.work.set(host, budget, position, Entry::Part(part))
    }

    fn open(
        &self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        parent: Option<usize>,
        object: ObjectId,
    ) -> Result<Option<Frame>, Fault<H::Error>> {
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
            Cursor::Array {
                next: 0,
                end: length,
            }
        } else if self.list.is_some() {
            Cursor::List(self.base)
        } else {
            Cursor::Keys(heap.own_keys(host, budget, object)?)
        };
        Ok(Some(Frame {
            parent,
            object,
            cursor,
            populated: false,
        }))
    }

    async fn next(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        position: usize,
    ) -> Result<Option<(Option<Key>, Value)>, Fault<H::Error>> {
        let (_, mut frame) = self.frame(position)?;
        let object = frame.object;
        let key = match &mut frame.cursor {
            Cursor::Array { next, end } => {
                if next == end {
                    return Ok(None);
                }
                let index = usize::try_from(*next).map_err(|_| Fault::Overflow)?;
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                self.update(host, budget, position, frame)?;
                return Ok(Some((
                    None,
                    element(host, budget, heap, object, index)
                        .await?
                        .unwrap_or(Value::Undefined),
                )));
            }
            Cursor::List(next) => {
                if self.list == Some(*next) {
                    return Ok(None);
                }
                let Entry::Key(key) = self.work.read(*next)? else {
                    return Err(Fault::InvalidState);
                };
                *next = next.checked_add(1).ok_or(Fault::Overflow)?;
                key
            }
            Cursor::Keys(keys) => loop {
                budget.charge(host, Resource::Fuel, 1)?;
                let Some(key) = keys.next(host, budget, heap)? else {
                    return Ok(None);
                };
                if let PropertyKey::String(id) = key
                    && heap
                        .own(host, budget, object, key)?
                        .is_some_and(|d| d.enumerable)
                {
                    break Key::Name(id);
                }
            },
        };
        self.update(host, budget, position, frame)?;
        let access::Get::Value(value) = key.read(host, budget, heap, object)? else {
            return Err(Fault::Unsupported);
        };
        Ok(Some((Some(key), value)))
    }

    async fn visit(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        root: Value,
    ) -> Result<Option<BuiltinStep>, Fault<H::Error>> {
        let mut parent = None;
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            let (key, value) = if let Some(index) = parent {
                let Some(member) = self.next(host, budget, heap, index).await? else {
                    let (depth, frame) = self.frame(index)?;
                    let close = Part {
                        depth,
                        key: None,
                        comma: false,
                        content: Content::Close {
                            array: frame.array(),
                            populated: frame.populated,
                        },
                    };
                    self.work.push(host, budget, Entry::Part(close)).await?;
                    parent = frame.parent;
                    if parent.is_none() {
                        break;
                    }
                    continue;
                };
                member
            } else {
                (None, root)
            };
            let content = match classify(host, budget, heap, value)? {
                Item::Omit if parent.is_none() => {
                    return Ok(Some(BuiltinStep::Return(Value::Undefined)));
                }
                Item::Omit if key.is_some() => continue,
                Item::Omit => Content::Scalar(Scalar::Null),
                Item::Scalar(scalar) => Content::Scalar(scalar),
                Item::TypeError => return Ok(Some(BuiltinStep::Error(ErrorKind::Type))),
                Item::Object(id) => {
                    let Some(frame) = self.open(host, budget, heap, parent, id)? else {
                        return Ok(Some(BuiltinStep::Error(ErrorKind::Type)));
                    };
                    Content::Open(frame)
                }
            };
            let (depth, comma) = if let Some(index) = parent {
                let (depth, mut frame) = self.frame(index)?;
                let comma = frame.populated;
                frame.populated = true;
                self.update(host, budget, index, frame)?;
                (depth.checked_add(1).ok_or(Fault::Overflow)?, comma)
            } else {
                (0, false)
            };
            let part = Part {
                depth,
                key,
                comma,
                content,
            };
            if matches!(content, Content::Open(_)) {
                parent = Some(self.work.end());
            }
            self.work.push(host, budget, Entry::Part(part)).await?;
            if parent.is_none() {
                break;
            }
        }
        Ok(None)
    }
}

pub async fn stringify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    call: Call<'_>,
    pending: Option<(Resume, Result<Value, Value>)>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: JsonHost,
{
    let options = match pin!(json_options::prepare(
        host, budget, heap, work, call, pending
    ))
    .await?
    {
        json_options::Step::Ready(options) => options,
        json_options::Step::Invoke(step) => return Ok(step),
    };
    let mut plan = Plan {
        work,
        base: options.base,
        list: options.list,
    };
    let gap = options.gap.units()?;
    if let Some(outcome) = pin!(plan.visit(host, budget, heap, call.arg(0))).await? {
        return Ok(CallStep::Complete(outcome));
    }
    let len = render(host, budget, plan.parts()?, gap, heap.strings()?, None)?;
    heap.reserve(host, budget, 1, len).await?;
    let mut batch = heap.batch();
    let result = batch.create_string(host, budget, len, |strings, output, budget| {
        render(host, budget, plan.parts()?, gap, strings, Some(output))
    })?;
    plan.work.truncate(budget, plan.base)?;
    budget.check(host)?;
    batch.commit();
    Ok(CallStep::Complete(BuiltinStep::Return(Value::String(
        result,
    ))))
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
    let mut put = |unit| {
        budget.charge(host, Resource::Fuel, 1)?;
        if let Some(ref mut output) = output {
            *output.get_mut(written).ok_or(Fault::Capacity)? = unit;
        }
        written = written.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    };
    for record in parts {
        let Entry::Part(part) = record.entry() else {
            return Err(Fault::InvalidState);
        };
        part.write(gap, strings, &mut put)?;
    }
    Ok(written)
}

fn classify<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    value: Value,
) -> Result<Item, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let scalar = match value {
        Value::Undefined | Value::Symbol(_) => return Ok(Item::Omit),
        Value::Boolean(boolean) => Scalar::Boolean(boolean),
        Value::Number(number) if number.is_finite() => Scalar::Number(number),
        Value::Null | Value::Number(_) => Scalar::Null,
        Value::String(id) => Scalar::String(Key::Name(id)),
        Value::BigInt(_) => {
            check_hook(
                host,
                budget,
                heap,
                heap.intrinsic(Intrinsic::BigIntPrototype)?,
            )?;
            return Ok(Item::TypeError);
        }
        Value::Object(object) => {
            check_hook(host, budget, heap, object)?;
            let kind = heap.kind(object)?;
            if kind.is_callable() {
                return Ok(Item::Omit);
            }
            if let ObjectKind::Boolean(boolean) = kind {
                Scalar::Boolean(boolean)
            } else if matches!(kind, ObjectKind::BigInt(_)) {
                return Ok(Item::TypeError);
            } else if matches!(kind, ObjectKind::RawJson) {
                let key = heap
                    .find(host, budget, &(*b"rawJSON").map(u16::from))?
                    .ok_or(Fault::InvalidState)?;
                let Value::String(text) = get(host, budget, heap, object, key)? else {
                    return Err(Fault::InvalidState);
                };
                Scalar::Raw(text)
            } else if matches!(kind, ObjectKind::Number(_) | ObjectKind::String(_)) {
                // TODO(anp) Resume ToPrimitive on wrappers with user-defined hooks.
                return Err(Fault::Unsupported);
            } else {
                return Ok(Item::Object(object));
            }
        }
    };
    Ok(Item::Scalar(scalar))
}

fn check_hook<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    // TODO(anp) Schedule a callable toJSON before invoking a replacer.
    if let Some(key) = heap.find(host, budget, &(*b"toJSON").map(u16::from))?
        && let Value::Object(method) = get(host, budget, heap, object, key)?
        && heap.kind(method)?.is_callable()
    {
        return Err(Fault::Unsupported);
    }
    Ok(())
}

fn get<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    object: ObjectId,
    key: StringId,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    match access::get(host, budget, heap, object, PropertyKey::String(key))? {
        access::Get::Value(value) => Ok(value),
        // TODO(anp) Execute the getter with the original receiver via the VM.
        access::Get::Getter(_) => Err(Fault::Unsupported),
    }
}
