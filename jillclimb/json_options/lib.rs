//! Observe the replacer list and indentation before serializing any value.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::Text;
use heap::{Heap, ObjectKind};
use json_output::{Gap, Key, Options};
use json_work::{Context, Entry, JsonHost, Work};
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Ready(Options),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    base: usize,
    next: Next,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Element(List),
    Primitive(Target, primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct List {
    array: ObjectId,
    next: u32,
    end: u32,
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Item(List),
    Spaces,
    Text,
}

impl Target {
    const fn hint(self) -> Hint {
        match self {
            Self::Item(_) | Self::Text => Hint::String,
            Self::Spaces => Hint::Number,
        }
    }
}

enum Action {
    Read(List),
    Element(List),
    Space,
    Convert(Target, Option<primitive::Resume>),
    Converted(Target),
}

/// The captured array length and index survive every getter and conversion.
/// A suspended conversion uses the original arguments from the VM frame.
pub async fn prepare<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    call: Call<'_>,
    pending: Option<(Resume, Result<Value, Value>)>,
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let mut list = None;
    let mut replacer = None;
    if let Value::Object(array) = call.arg(1) {
        let kind = heap.kind(array)?;
        if kind.is_callable() {
            if !work.callbacks() {
                return Err(Fault::Unsupported);
            }
            replacer = Some(array);
        } else if let ObjectKind::Array { length, .. } = kind {
            list = Some(List {
                array,
                next: 0,
                end: length,
            });
        }
    }
    let (base, mut action, mut value) = if let Some((resume, result)) = pending {
        let value = match result {
            Ok(v) => v,
            Err(thrown) => {
                heap.check_value(thrown)?;
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown))));
            }
        };
        heap.check_value(value)?;
        let action = match resume.next {
            Next::Element(list) => Action::Element(list),
            Next::Primitive(target, input) => Action::Convert(target, Some(input)),
        };
        (resume.base, action, value)
    } else {
        (
            work.end(),
            list.map_or(Action::Space, Action::Read),
            Value::Undefined,
        )
    };
    let gap = loop {
        budget.charge(host, Resource::Fuel, 1)?;
        action = match action {
            Action::Read(mut list) => {
                if list.next == list.end {
                    Action::Space
                } else {
                    let index = usize::try_from(list.next).map_err(|_| Fault::Overflow)?;
                    list.next = list.next.checked_add(1).ok_or(Fault::Overflow)?;
                    let item = pin!(array_like::element_get(
                        host, budget, heap, list.array, index
                    ))
                    .await?;
                    match item {
                        None => Action::Read(list),
                        Some(Get::Value(v)) => {
                            value = v;
                            Action::Element(list)
                        }
                        Some(Get::Getter(callee)) => {
                            return Ok(Step::Invoke(CallStep::Call {
                                callee,
                                receiver: Value::Object(list.array),
                                args: Arguments::None,
                                resume: Resume {
                                    base,
                                    next: Next::Element(list),
                                },
                            }));
                        }
                    }
                }
            }
            Action::Element(list) => match value {
                Value::String(_) | Value::Number(_) => Action::Converted(Target::Item(list)),
                Value::Object(id)
                    if matches!(
                        heap.kind(id)?,
                        ObjectKind::String(_) | ObjectKind::Number(_)
                    ) =>
                {
                    Action::Convert(Target::Item(list), None)
                }
                Value::Undefined
                | Value::Null
                | Value::Boolean(_)
                | Value::Object(_)
                | Value::Symbol(_)
                | Value::BigInt(_) => Action::Read(list),
            },
            Action::Space => {
                value = call.arg(2);
                match value {
                    Value::Number(n) => break Gap::number(n)?,
                    Value::String(id) => break Gap::text(heap.string(id)?),
                    Value::Object(id) if matches!(heap.kind(id)?, ObjectKind::String(_)) => {
                        Action::Convert(Target::Text, None)
                    }
                    Value::Object(id) if matches!(heap.kind(id)?, ObjectKind::Number(_)) => {
                        Action::Convert(Target::Spaces, None)
                    }
                    Value::Undefined
                    | Value::Null
                    | Value::Boolean(_)
                    | Value::Object(_)
                    | Value::Symbol(_)
                    | Value::BigInt(_) => break Gap::default(),
                }
            }
            Action::Convert(target, input) => {
                if !work.callbacks() {
                    return Err(Fault::Unsupported);
                }
                let step = if let Some(input) = input {
                    pin!(primitive::resume(host, budget, heap, input, Ok(value))).await?
                } else {
                    pin!(primitive::begin(host, budget, heap, value, target.hint())).await?
                };
                let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                    return Ok(Step::Invoke(step.map_resume(|next| Resume {
                        base,
                        next: Next::Primitive(target, next),
                    })));
                };
                value = if target.hint() == Hint::String {
                    pin!(context.spelling(budget, heap, primitive)).await?
                } else {
                    primitive
                };
                Action::Converted(target)
            }
            Action::Converted(Target::Item(list)) => {
                let Some(key) = Key::new(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                pin!(append(host, budget, heap, work, base, key)).await?;
                Action::Read(list)
            }
            Action::Converted(Target::Spaces) => {
                let Some(n) = coerce::to_number(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                break Gap::number(n)?;
            }
            Action::Converted(Target::Text) => {
                let Some(text) = Text::new(value)? else {
                    return Ok(TYPE_ERROR);
                };
                break Gap::text(text.units(heap.strings()?)?);
            }
        };
    };
    let list = list.map(|_| work.end());
    Ok(Step::Ready(Options {
        base,
        list,
        replacer,
        gap,
    }))
}

async fn append<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    work: &mut Work<H>,
    base: usize,
    key: Key,
) -> Result<(), Fault<H::Error>>
where
    H: JsonHost,
{
    for slot in work.records(base..work.end())? {
        budget.charge(host, Resource::Fuel, 1)?;
        let Entry::Key(existing) = slot.entry() else {
            return Err(Fault::InvalidState);
        };
        if existing.same(key, heap)? {
            return Ok(());
        }
    }
    pin!(work.push(host, budget, Entry::Key(key))).await?;
    Ok(())
}
