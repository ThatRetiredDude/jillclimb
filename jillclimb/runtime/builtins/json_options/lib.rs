//! Observe the replacer list and indentation before serializing any value.
#![no_std]

use core::num::NonZeroUsize;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_json_output::{Gap, Key, ListedName, Member, Options};
use jillclimb_json_work::{Context, Entry, JsonHost, Work};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

pub enum Step {
    Ready(Options),
    Invoke(CallStep<Resume>),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    next: Next,
}

#[derive(Clone, Copy, Debug)]
struct State {
    base: usize,
    replacer: Replacer,
}

#[derive(Clone, Copy, Debug)]
enum Replacer {
    Absent,
    Function(ObjectId),
    Keys(ObjectId),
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
    let (state, next, value) = if let Some((resume, result)) = pending {
        let value = match result {
            Ok(v) => v,
            Err(thrown) => {
                heap.check_value(thrown)?;
                return Ok(Step::Invoke(CallStep::Complete(BuiltinStep::Throw(thrown))));
            }
        };
        heap.check_value(value)?;
        (resume.state, Some(resume.next), value)
    } else {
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
                base: work.end(),
                replacer,
            },
            None,
            Value::Undefined,
        )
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
    pin!(advance(
        context,
        budget,
        heap,
        work,
        call.arg(2),
        state,
        (action, value)
    ))
    .await
}

async fn advance<H>(
    context: &Context<'_, H>,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    work: &mut Work<H>,
    space: Value,
    state: State,
    input: (Action, Value),
) -> Result<Step, Fault<H::Error>>
where
    H: JsonHost,
{
    let host = context.host();
    let (mut action, mut value) = input;
    let gap = loop {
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
                value = space;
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
                let Some(item) = ListedName::new(host, budget, heap, value)? else {
                    return Ok(TYPE_ERROR);
                };
                pin!(append(host, budget, work, state.base, item)).await?;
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
    let (list, replacer) = match state.replacer {
        Replacer::Absent => (None, None),
        Replacer::Function(id) => (None, Some(id)),
        Replacer::Keys(_) => (Some(work.end()), None),
    };
    Ok(Step::Ready(Options {
        base: state.base,
        list,
        replacer,
        gap,
    }))
}

/// Keep first-occurrence order in scratch. Links index the same records
/// across growth, suspension and nested calls without retaining heap names.
async fn append<H>(
    host: &H,
    budget: &mut Budget,
    work: &mut Work<H>,
    base: usize,
    (key, name): (Key, ListedName),
) -> Result<(), Fault<H::Error>>
where
    H: JsonHost,
{
    let end = work.end();
    let mut index = base;
    let mut depth = 0;
    while index < end {
        budget.charge_fuel(host, 1).await?;
        let Entry::Listed(old, existing, mut children) = work.read(index)? else {
            return Err(Fault::InvalidState);
        };
        if existing == name {
            return Ok(());
        }
        let edge = name.edge(depth).ok_or(Fault::InvalidState)?;
        let child = children.get_mut(edge).ok_or(Fault::InvalidState)?;
        let Some(next) = *child else {
            *child = NonZeroUsize::new(end);
            work.set(host, budget, index, Entry::Listed(old, existing, children))?;
            break;
        };
        depth = depth.checked_add(1).ok_or(Fault::Overflow)?;
        index = next.get();
    }
    pin!(work.push(host, budget, Entry::Listed(key, name, [None; 2]))).await?;
    Ok(())
}
