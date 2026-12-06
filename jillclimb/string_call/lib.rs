//! Resumable String built-ins. Complete each observable conversion before
//! reading the next operand, then dispatch the resulting primitives.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use call::{BuiltinStep, Call, CallStep, ErrorKind};
use coerce::{to_number, to_string};
use heap::{Heap, HeapHost};
use intrinsic::StringMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use value::Value;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

/// The VM owns the original arguments. Only completed conversions and
/// the pending operation are saved on the metered guest stack.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    conversion: primitive::Resume,
}

#[derive(Clone, Copy, Debug)]
struct State {
    method: StringMethod,
    plan: Plan,
    receiver: Value,
    args: [Value; 2],
    stage: Stage,
}

impl State {
    const fn first(self) -> Stage {
        match self.plan {
            Plan::Number | Plan::Range | Plan::Pad => Stage::FirstNumber,
            Plan::Guarded if matches!(self.args[0], Value::Object(_)) => Stage::RejectRegExp,
            Plan::Guarded | Plan::Search | Plan::Attribute | Plan::Replace => Stage::FirstString,
            Plan::Normalize if !matches!(self.args[0], Value::Undefined) => Stage::FirstString,
            Plan::Split if !matches!(self.args[1], Value::Undefined) => Stage::SecondNumber,
            Plan::Split => self.separator(),
            Plan::Normalize | Plan::Native | Plan::Subject | Plan::Constructor | Plan::RegExp => {
                Stage::Finish
            }
        }
    }

    const fn separator(self) -> Stage {
        if matches!(self.args[0], Value::Undefined) {
            Stage::Finish
        } else {
            Stage::FirstString
        }
    }

    fn second<H>(&self, heap: &Heap<H>) -> Result<Stage, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let value = self.args[1];
        if matches!(value, Value::Undefined) {
            return Ok(Stage::Finish);
        }
        match self.plan {
            Plan::Search | Plan::Guarded | Plan::Range => Ok(Stage::SecondNumber),
            Plan::Pad => {
                let (Value::String(source), Value::Number(length)) = (self.receiver, self.args[0])
                else {
                    return Err(Fault::InvalidState);
                };
                if heap.string(source)?.len() < Length::from_number(length).get() {
                    Ok(Stage::SecondString)
                } else {
                    Ok(Stage::Finish)
                }
            }
            Plan::Replace => {
                if let Value::Object(object) = value
                    && heap.kind(object)?.is_callable()
                {
                    Ok(Stage::Finish)
                } else {
                    Ok(Stage::SecondString)
                }
            }
            Plan::Native
            | Plan::Subject
            | Plan::Attribute
            | Plan::Constructor
            | Plan::Number
            | Plan::RegExp
            | Plan::Normalize
            | Plan::Split => Ok(Stage::Finish),
        }
    }

    fn apply<H>(&mut self, heap: &Heap<H>, value: Value) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.stage = match self.stage {
            Stage::Subject => {
                self.receiver = value;
                self.first()
            }
            Stage::FirstString | Stage::FirstNumber => {
                self.args[0] = value;
                self.second(heap)?
            }
            Stage::SecondString | Stage::SecondNumber => {
                self.args[1] = value;
                if self.method == StringMethod::Split {
                    self.separator()
                } else {
                    Stage::Finish
                }
            }
            Stage::RejectRegExp | Stage::Finish => return Err(Fault::InvalidState),
        };
        Ok(())
    }
}

/// The steps that can consult an argument after the subject is coerced.
#[derive(Clone, Copy, Debug)]
enum Plan {
    Native,
    Constructor,
    Subject,
    Number,
    Range,
    Pad,
    Guarded,
    Search,
    Attribute,
    Normalize,
    Replace,
    Split,
    RegExp,
}

impl Plan {
    const fn of(method: StringMethod) -> Self {
        match method {
            StringMethod::Constructor => Self::Constructor,
            StringMethod::Raw
            | StringMethod::FromCharCode
            | StringMethod::FromCodePoint
            | StringMethod::ValueOf
            | StringMethod::ToString
            | StringMethod::Next => Self::Native,
            StringMethod::Concat
            | StringMethod::LocaleCompare
            | StringMethod::ToLocaleUpperCase
            | StringMethod::ToLocaleLowerCase
            | StringMethod::ToLowerCase
            | StringMethod::ToUpperCase
            | StringMethod::IsWellFormed
            | StringMethod::ToWellFormed
            | StringMethod::Trim
            | StringMethod::TrimStart
            | StringMethod::TrimEnd
            | StringMethod::Iterator
            | StringMethod::Big
            | StringMethod::Blink
            | StringMethod::Bold
            | StringMethod::Fixed
            | StringMethod::Italics
            | StringMethod::Small
            | StringMethod::Strike
            | StringMethod::Sub
            | StringMethod::Sup => Self::Subject,
            StringMethod::At
            | StringMethod::CharAt
            | StringMethod::CharCodeAt
            | StringMethod::CodePointAt
            | StringMethod::Repeat => Self::Number,
            StringMethod::Slice | StringMethod::Substring | StringMethod::Substr => Self::Range,
            StringMethod::PadStart | StringMethod::PadEnd => Self::Pad,
            StringMethod::Includes | StringMethod::StartsWith | StringMethod::EndsWith => {
                Self::Guarded
            }
            StringMethod::IndexOf | StringMethod::LastIndexOf => Self::Search,
            StringMethod::Anchor
            | StringMethod::Fontcolor
            | StringMethod::Fontsize
            | StringMethod::Link => Self::Attribute,
            StringMethod::Normalize => Self::Normalize,
            StringMethod::Replace | StringMethod::ReplaceAll => Self::Replace,
            StringMethod::Split => Self::Split,
            StringMethod::Match | StringMethod::MatchAll | StringMethod::Search => Self::RegExp,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Subject,
    RejectRegExp,
    FirstString,
    FirstNumber,
    SecondString,
    SecondNumber,
    Finish,
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if method != StringMethod::Constructor && call.new_target.is_some() {
        return Ok(TYPE);
    }
    let receiver = call.receiver;
    let args = [call.arg(0), call.arg(1)];
    let plan = Plan::of(method);
    let first_object = matches!(args[0], Value::Object(_));
    let stage = if matches!(plan, Plan::Constructor) && first_object {
        Stage::FirstString
    } else if matches!(plan, Plan::Native | Plan::Constructor) {
        Stage::Finish
    } else if matches!(receiver, Value::Undefined | Value::Null) {
        return Ok(TYPE);
    } else if matches!(plan, Plan::RegExp)
        || (matches!(plan, Plan::Replace | Plan::Split) && first_object)
    {
        // TODO(anp) enter symbol dispatch before subject coercion.
        return Err(Fault::Unsupported);
    } else if first_object
        || matches!(receiver, Value::Object(_))
        || matches!(args[1], Value::Object(_))
    {
        Stage::Subject
    } else {
        Stage::Finish
    };
    let state = State {
        method,
        plan,
        receiver,
        args,
        stage,
    };
    pin!(advance(host, budget, heap, state, call, None)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    let state = resume.state;
    let step = pin!(primitive::resume(
        host,
        budget,
        heap,
        resume.conversion,
        result
    ))
    .await?;
    if let CallStep::Complete(BuiltinStep::Return(value)) = step {
        pin!(advance(host, budget, heap, state, call, Some(value))).await
    } else {
        Ok(step.map_resume(|conversion| Resume { state, conversion }))
    }
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut state: State,
    call: Call<'_>,
    mut converted: Option<Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge(host, Resource::Fuel, 1)?;
        let (value, hint) = match state.stage {
            Stage::Subject => (state.receiver, Hint::String),
            Stage::FirstString => (state.args[0], Hint::String),
            Stage::FirstNumber => (state.args[0], Hint::Number),
            Stage::SecondString => (state.args[1], Hint::String),
            Stage::SecondNumber => (state.args[1], Hint::Number),
            // TODO(anp) enter the shared symbol dispatch before converting a needle.
            Stage::RejectRegExp => return Err(Fault::Unsupported),
            Stage::Finish => break,
        };
        let value = if let Some(value) = converted.take() {
            value
        } else if matches!(value, Value::Object(_)) {
            let step = pin!(primitive::begin(host, budget, heap, value, hint)).await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return Ok(step.map_resume(|conversion| Resume { state, conversion }));
            }
        } else {
            value
        };
        let value = if hint == Hint::Number {
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            Value::Number(number)
        } else {
            let Some(id) = pin!(to_string(host, budget, heap, value)).await? else {
                return Ok(TYPE);
            };
            Value::String(id)
        };
        state.apply(heap, value)?;
    }
    // TODO(anp) use frame scratch for arbitrary variadic guest conversions.
    let args = if matches!(state.plan, Plan::Native | Plan::Subject) || call.args.is_empty() {
        call.args
    } else {
        &state.args
    };
    let call = Call {
        receiver: state.receiver,
        args,
        ..call
    };
    let result = if state.method == StringMethod::Normalize {
        pin!(intl_builtin::normalize(host, budget, heap, call)).await?
    } else {
        pin!(string_builtin::call(host, budget, heap, state.method, call)).await?
    };
    Ok(CallStep::Complete(result))
}
