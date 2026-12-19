//! Observe the replacer list and indentation before serializing any value.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, Request};
use jillclimb_coerce::Text;
use jillclimb_heap::ObjectKind;
use jillclimb_json_output::{Gap, Member, Options, Replacer};
use jillclimb_json_work::{Context, Guard, JsonHost};
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Ready(Options, Value),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    next: Next,
}

#[derive(Clone, Copy, Debug)]
struct State {
    replacer: Replacer<ObjectId>,
    root: Value,
    space: Value,
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Length(jillclimb_array_length::Resume),
    Element(List),
    Primitive(Target, jillclimb_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct List {
    array: ObjectId,
    next: usize,
    end: usize,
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
    Convert(Target, Option<jillclimb_primitive::Resume>),
    Converted(Target),
}

/// Replacer getters can run before the serializer reads its root or
/// indentation. Both still come from the original call.
pub async fn prepare<H>(
    context: &Context<'_, H>,
    guard: &mut Guard<'_, H>,
    request: Request<'_, Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    guard.check_context(context)?;
    let (budget, heap, work) = guard.split();
    let (state, next, value) = match request {
        Request::Resume(resume, result) => {
            let value = match result {
                Ok(v) => v,
                Err(thrown) => {
                    heap.check_value(thrown)?;
                    return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown))));
                }
            };
            heap.check_value(value)?;
            (resume.state, Some(resume.next), value)
        }
        Request::Begin(call) => {
            // IsArray can throw after revocation. Classify the replacer once,
            // before any length, index or indentation conversion.
            let replacer = if let Value::Object(id) = call.arg(1) {
                if heap.kind(id)?.is_callable() {
                    if !work.callbacks() {
                        return Err(Fault::Unsupported);
                    }
                    Replacer::Function(id)
                } else {
                    match jillclimb_array_like::is_array(host, budget, heap, Value::Object(id))? {
                        Some(true) => Replacer::Keys(id),
                        Some(false) => Replacer::Absent,
                        None => return Ok(TYPE_ERROR),
                    }
                }
            } else {
                Replacer::Absent
            };
            (
                State {
                    root: call.arg(0),
                    space: call.arg(2),
                    replacer,
                },
                None,
                Value::Undefined,
            )
        }
    };
    let action = match next {
        Some(Next::Element(list)) => Action::Element(list),
        Some(Next::Primitive(target, input)) => Action::Convert(target, Some(input)),
        None | Some(Next::Length(_)) => {
            if let Replacer::Keys(array) = state.replacer {
                let step = if let Some(Next::Length(input)) = next {
                    pin!(jillclimb_array_length::resume(
                        host,
                        budget,
                        heap,
                        input,
                        Ok(value)
                    ))
                    .await?
                } else {
                    pin!(jillclimb_array_length::begin(host, budget, heap, array)).await?
                };
                match step {
                    jillclimb_array_length::Step::Length(length) => Action::Read(List {
                        array,
                        next: 0,
                        end: length.get(),
                    }),
                    jillclimb_array_length::Step::Invoke(step) => {
                        return Ok(Step::Invoke(step.map_resume(|next| Resume {
                            state,
                            next: Next::Length(next),
                        })));
                    }
                }
            } else {
                Action::Space
            }
        }
    };
    pin!(advance(context, guard, state, (action, value))).await
}

async fn advance<H>(
    context: &Context<'_, H>,
    guard: &mut Guard<'_, H>,
    state: State,
    input: (Action, Value),
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let (mut action, mut value) = input;
    let gap = loop {
        let (budget, heap, work) = guard.split();
        budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Read(mut list) => {
                if list.next == list.end {
                    Action::Space
                } else {
                    let index = list.next;
                    list.next = list.next.checked_add(1).ok_or(Fault::Overflow)?;
                    let member = Member::Element(list.array, index);
                    let step = pin!(member.read(host, budget, heap)).await?;
                    let CallStep::Complete(BuiltinStep::Return(v)) = step else {
                        return Ok(Step::Invoke(step.map_resume(|()| Resume {
                            state,
                            next: Next::Element(list),
                        })));
                    };
                    value = v;
                    Action::Element(list)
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
                value = state.space;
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
                    pin!(jillclimb_primitive::resume(
                        host,
                        budget,
                        heap,
                        input,
                        Ok(value)
                    ))
                    .await?
                } else {
                    pin!(jillclimb_primitive::begin(
                        host,
                        budget,
                        heap,
                        value,
                        target.hint()
                    ))
                    .await?
                };
                let CallStep::Complete(BuiltinStep::Return(primitive)) = step else {
                    return Ok(Step::Invoke(step.map_resume(|next| Resume {
                        state,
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
                if !pin!(guard.list(host, value)).await? {
                    return Ok(TYPE_ERROR);
                }
                Action::Read(list)
            }
            Action::Converted(Target::Spaces) => {
                let Some(n) = jillclimb_coerce::to_number(host, budget, heap, value)? else {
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
    let replacer = match state.replacer {
        Replacer::Absent => Replacer::Absent,
        Replacer::Function(id) => Replacer::Function(id),
        Replacer::Keys(_) => Replacer::Keys(guard.split().2.end()),
    };
    let options = Options::new(guard.base(), replacer, gap).ok_or(Fault::InvalidState)?;
    Ok(Step::Ready(options, state.root))
}
