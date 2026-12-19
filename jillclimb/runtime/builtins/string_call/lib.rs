//! Resumable String built-ins. Complete each observable conversion before
//! reading the next operand, then dispatch the resulting primitives.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::{Text, to_number};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, StringMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_string_builtin::Wrapper;
use jillclimb_value::{ObjectId, Value};

pub use jillclimb_string_replace::Method as Replacement;

const TYPE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

/// Calls without a work window can never need replacement registers.
#[derive(Clone, Copy, Debug)]
pub struct Ordinary(StringMethod);

impl Ordinary {
    pub const fn select(method: StringMethod) -> Option<Self> {
        if Replacement::select(method).is_some() {
            None
        } else {
            Some(Self(method))
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WorkResume(Resume);

/// Only concat borrows an argument window again. Fixed operands, defaults
/// and construction mode belong to the pending invocation.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Pending>);

#[derive(Clone, Copy, Debug)]
enum Pending {
    Convert(State, Conversion),
    Pattern(Option<Value>, jillclimb_string_regexp::Resume),
    Prototype(Wrapper, jillclimb_constructor_prototype::Lookup),
    Replace(jillclimb_string_replace::Resume),
    Case(jillclimb_string_case::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Number(jillclimb_primitive::Resume),
    Text(jillclimb_text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct State {
    method: StringMethod,
    plan: Plan,
    receiver: Value,
    args: [Value; 2],
    defined: [bool; 2],
    stage: Stage,
}

/// Guest conversion either parks a continuation or produces fully
/// converted operands. Poll dispatch only after the conversion stack returns.
enum Input {
    Step(WorkStep<Resume>),
    Advance(State, Option<Value>),
}

struct Ready(State);

enum Prepared {
    Step(WorkStep<Resume>),
    Ready(Ready),
}

impl State {
    const fn first(self) -> Stage {
        match self.plan {
            Plan::Number | Plan::Range | Plan::Pad => Stage::FirstNumber,
            Plan::Guarded(_) if matches!(self.args[0], Value::Object(_)) => Stage::RejectRegExp,
            Plan::Guarded(_) | Plan::Search | Plan::Attribute | Plan::Replace(_) => {
                Stage::FirstString
            }
            Plan::Normalize if !matches!(self.args[0], Value::Undefined) => Stage::FirstString,
            Plan::Split if !matches!(self.args[1], Value::Undefined) => Stage::SecondNumber,
            Plan::Split => self.separator(),
            Plan::Normalize
            | Plan::Native
            | Plan::Concat(_)
            | Plan::Subject
            | Plan::Constructor { .. }
            | Plan::RegExp => Stage::Finish,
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
            Plan::Search | Plan::Guarded(_) | Plan::Range => Ok(Stage::SecondNumber),
            Plan::Pad => {
                let Value::Number(length) = self.args[0] else {
                    return Err(Fault::InvalidState);
                };
                let source = Text::new(self.receiver)?.ok_or(Fault::InvalidState)?;
                if source.units(heap.strings()?)?.len() < Length::from_number(length).get() {
                    Ok(Stage::SecondString)
                } else {
                    Ok(Stage::Finish)
                }
            }
            Plan::Replace(_) => {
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
            | Plan::Concat(_)
            | Plan::Attribute
            | Plan::Constructor { .. }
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
            Stage::Hook | Stage::RejectRegExp | Stage::Finish => return Err(Fault::InvalidState),
        };
        Ok(())
    }

    fn suspend<H, T>(
        self,
        heap: &mut Heap<H>,
        step: CallStep<T>,
        convert: impl FnOnce(T) -> Conversion,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
        T: Copy,
    {
        suspend(heap, WorkStep::Run(step), |pending| {
            Pending::Convert(self, convert(pending))
        })
    }
}

/// The steps that can consult an argument after the subject is coerced.
#[derive(Clone, Copy, Debug)]
enum Plan {
    Native,
    Constructor {
        target: Option<ObjectId>,
        supplied: bool,
    },
    Concat(usize),
    Subject,
    Number,
    Range,
    Pad,
    Guarded(Value),
    Search,
    Attribute,
    Normalize,
    Replace(Replacement),
    Split,
    RegExp,
}

impl Plan {
    const fn of(method: StringMethod, call: Call<'_>) -> Self {
        match method {
            StringMethod::Constructor => Self::Constructor {
                target: call.new_target,
                supplied: !call.args.is_empty(),
            },
            StringMethod::Raw
            | StringMethod::FromCharCode
            | StringMethod::FromCodePoint
            | StringMethod::ValueOf
            | StringMethod::ToString
            | StringMethod::Next => Self::Native,
            StringMethod::Concat => Self::Concat(call.args.len()),
            StringMethod::LocaleCompare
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
                Self::Guarded(call.receiver)
            }
            StringMethod::IndexOf | StringMethod::LastIndexOf => Self::Search,
            StringMethod::Anchor
            | StringMethod::Fontcolor
            | StringMethod::Fontsize
            | StringMethod::Link => Self::Attribute,
            StringMethod::Normalize => Self::Normalize,
            StringMethod::Replace => Self::Replace(Replacement::Replace),
            StringMethod::ReplaceAll => Self::Replace(Replacement::ReplaceAll),
            StringMethod::Split => Self::Split,
            StringMethod::Match | StringMethod::MatchAll | StringMethod::Search => Self::RegExp,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Stage {
    Hook,
    Subject,
    RejectRegExp,
    FirstString,
    FirstNumber,
    SecondString,
    SecondNumber,
    Finish,
}

fn suspend<H, T>(
    heap: &mut Heap<H>,
    step: WorkStep<T>,
    convert: impl FnOnce(T) -> Pending,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
    T: Copy,
{
    step.try_map_resume(|pending| heap.suspend_getter(convert(pending)).map(Resume))
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Ordinary,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = pin!(start(host, budget, heap, method.0, call)).await;
    pin!(finish(host, budget, heap, call.args, next))
        .await
        .and_then(single)
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    args: &[Value],
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = pin!(proceed(host, budget, heap, args, &mut [], resume, result)).await;
    pin!(finish(host, budget, heap, args, next))
        .await
        .and_then(single)
}

const fn single<E>(step: WorkStep<Resume>) -> Result<CallStep<Resume>, Fault<E>> {
    match step {
        WorkStep::Run(step) => Ok(step),
        WorkStep::Prepare { .. } => Err(Fault::Unsupported),
    }
}

/// Replacement methods can request one register window after observable
/// symbol hooks and argument conversions have finished.
pub async fn begin_work<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Replacement,
    call: Call<'_>,
) -> Result<WorkStep<WorkResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = pin!(start(host, budget, heap, method.intrinsic(), call)).await;
    pin!(finish(host, budget, heap, call.args, next))
        .await
        .map(|step| step.map_resume(WorkResume))
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<Input, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    budget.check(host)?;
    if method != StringMethod::Constructor && call.new_target.is_some() {
        return Ok(Input::Step(TYPE));
    }
    if jillclimb_string_case::handles(method) {
        let step = pin!(jillclimb_string_case::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return suspend(heap, WorkStep::Run(step), Pending::Case).map(Input::Step);
    }
    let receiver = call.receiver;
    let args = [call.arg(0), call.arg(1)];
    let plan = Plan::of(method, call);
    let first_object = matches!(args[0], Value::Object(_));
    let first = matches!(args[0], Value::Object(_) | Value::BigInt(_));
    let converting = first || (call.new_target.is_some() && !call.args.is_empty());
    let stage = if matches!(plan, Plan::Constructor { .. }) && converting {
        Stage::FirstString
    } else if matches!(plan, Plan::Native | Plan::Constructor { .. }) {
        Stage::Finish
    } else if matches!(receiver, Value::Undefined | Value::Null) {
        // RequireObjectCoercible precedes argument conversion and symbol hooks.
        let detail = if matches!(receiver, Value::Null) {
            "null cannot be converted to an object"
        } else {
            "undefined cannot be converted to an object"
        };
        let error = pin!(Diagnostic::Type(detail).create(host, budget, heap)).await?;
        return Ok(Input::Step(WorkStep::Run(CallStep::Complete(
            BuiltinStep::Throw(Value::Object(error)),
        ))));
    } else if matches!(plan, Plan::RegExp)
        || (matches!(plan, Plan::Replace(_) | Plan::Split) && first_object)
    {
        Stage::Hook
    } else if first
        || matches!(receiver, Value::Object(_) | Value::BigInt(_))
        || matches!(args[1], Value::Object(_) | Value::BigInt(_))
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
        defined: args.map(|value| !matches!(value, Value::Undefined)),
        stage,
    };
    Ok(Input::Advance(state, None))
}

pub async fn resume_work<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: WorkResume,
    result: Result<Value, Value>,
) -> Result<WorkStep<WorkResume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = pin!(proceed(
        host,
        budget,
        heap,
        &[],
        registers,
        resume.0,
        result
    ))
    .await;
    pin!(finish(host, budget, heap, &[], next))
        .await
        .map(|step| step.map_resume(WorkResume))
}

async fn proceed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Input, Fault<H::Error>>
where
    H: HeapHost,
{
    let pending = resume.0.enter(heap)?;
    heap.check_payer(budget)?;
    if let Pending::Convert(state, _) = pending
        && let Plan::Concat(count) = state.plan
        && count != args.len()
    {
        return Err(Fault::InvalidState);
    }
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    // Keep result conversion off the poll stack while a proxy reads its flags.
    match pending {
        Pending::Case(pending) => {
            let step = pin!(jillclimb_string_case::resume(
                host, budget, heap, pending, result
            ))
            .await;
            step.and_then(|step| suspend(heap, WorkStep::Run(step), Pending::Case).map(Input::Step))
        }
        Pending::Replace(pending) => {
            let step = pin!(jillclimb_string_replace::resume(
                host, budget, heap, registers, pending, result
            ))
            .await;
            step.and_then(|step| suspend(heap, step, Pending::Replace).map(Input::Step))
        }
        Pending::Pattern(subject, pending) => {
            let step = pin!(jillclimb_string_regexp::resume(
                host, budget, heap, pending, result
            ))
            .await;
            step.and_then(|step| {
                if let Some(step) = step {
                    return suspend(heap, WorkStep::Run(step), |pending| {
                        Pending::Pattern(subject, pending)
                    })
                    .map(Input::Step);
                }
                let (receiver, operands) = pending.operands(heap)?;
                let method = pending.method();
                let state = State {
                    method,
                    plan: Plan::of(
                        method,
                        Call {
                            receiver,
                            new_target: None,
                            args: &operands,
                        },
                    ),
                    receiver: subject.unwrap_or(receiver),
                    args: operands,
                    defined: operands.map(|value| !matches!(value, Value::Undefined)),
                    stage: if subject.is_some() {
                        Stage::FirstString
                    } else {
                        Stage::Subject
                    },
                };
                Ok(Input::Advance(state, None))
            })
        }
        Pending::Prototype(source, lookup) => {
            let value = match result {
                Err(thrown) => {
                    return Ok(Input::Step(WorkStep::Run(CallStep::Complete(
                        BuiltinStep::Throw(thrown),
                    ))));
                }
                Ok(value) => value,
            };
            let Some(prototype) = lookup.finish(host, budget, heap, value)? else {
                return Ok(Input::Step(TYPE));
            };
            let wrapper = pin!(source.create(host, budget, heap, prototype)).await?;
            Ok(Input::Step(WorkStep::Run(CallStep::Complete(wrapper))))
        }
        Pending::Convert(state, conversion) => {
            pin!(convert(host, budget, heap, state, conversion, result)).await
        }
    }
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: State,
    conversion: Conversion,
    result: Result<Value, Value>,
) -> Result<Input, Fault<H::Error>>
where
    H: HeapHost,
{
    let converted = match conversion {
        Conversion::Number(pending) => {
            let step = pin!(jillclimb_primitive::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return state
                    .suspend(heap, step, Conversion::Number)
                    .map(Input::Step);
            }
        }
        Conversion::Text(pending) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return state.suspend(heap, step, Conversion::Text).map(Input::Step);
            }
        }
    };
    Ok(Input::Advance(state, Some(converted)))
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut state: State,
    mut converted: Option<Value>,
) -> Result<Prepared, Fault<H::Error>>
where
    H: HeapHost,
{
    loop {
        budget.charge_fuel(host, 1).await?;
        let (value, hint) = match state.stage {
            Stage::Subject => (state.receiver, Hint::String),
            Stage::FirstString => (state.args[0], Hint::String),
            Stage::FirstNumber => (state.args[0], Hint::Number),
            Stage::SecondString => (state.args[1], Hint::String),
            Stage::SecondNumber => (state.args[1], Hint::Number),
            Stage::Hook | Stage::RejectRegExp => {
                // Match, replace and split observe the original receiver.
                // The predicates check only the pattern here. Keep their
                // converted subject separate from the original receiver.
                let subject = matches!(state.stage, Stage::RejectRegExp).then_some(state.receiver);
                let receiver = if let Plan::Guarded(receiver) = state.plan {
                    receiver
                } else {
                    state.receiver
                };
                state.stage = if matches!(state.stage, Stage::Hook) {
                    Stage::Subject
                } else {
                    Stage::FirstString
                };
                let step = pin!(jillclimb_string_regexp::begin(
                    host,
                    budget,
                    heap,
                    state.method,
                    Call {
                        receiver,
                        new_target: None,
                        args: &state.args,
                    }
                ))
                .await?;
                if let Some(step) = step {
                    return suspend(heap, WorkStep::Run(step), |pending| {
                        Pending::Pattern(subject, pending)
                    })
                    .map(Prepared::Step);
                }
                continue;
            }
            Stage::Finish => break,
        };
        let value = if let Some(value) = converted.take() {
            value
        } else if hint == Hint::String && matches!(value, Value::Object(_) | Value::BigInt(_)) {
            let step = pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return state
                    .suspend(heap, step, Conversion::Text)
                    .map(Prepared::Step);
            }
        } else if matches!(value, Value::Object(_)) {
            let step = pin!(jillclimb_primitive::begin(host, budget, heap, value, hint)).await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return state
                    .suspend(heap, step, Conversion::Number)
                    .map(Prepared::Step);
            }
        } else {
            value
        };
        let value = if hint == Hint::Number {
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(Prepared::Step(TYPE));
            };
            Value::Number(number)
        } else if matches!(value, Value::Symbol(_)) {
            return Ok(Prepared::Step(TYPE));
        } else {
            // Preserve the immutable primitive across the remaining
            // conversions. No intermediate spelling needs a heap slot.
            value
        };
        state.apply(heap, value)?;
    }
    Ok(Prepared::Ready(Ready(state)))
}

async fn finish<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    next: Result<Input, Fault<H::Error>>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    let (state, converted) = match next {
        Err(fault) => return Err(fault),
        Ok(Input::Step(step)) => return Ok(step),
        Ok(Input::Advance(state, converted)) => (state, converted),
    };
    let next = pin!(advance(host, budget, heap, state, converted)).await;
    let ready = match next {
        Ok(Prepared::Step(step)) => return Ok(step),
        Err(fault) => return Err(fault),
        Ok(Prepared::Ready(ready)) => ready,
    };
    let state = &ready.0;
    if matches!(
        state.plan,
        Plan::Native | Plan::Constructor { target: None, .. }
    ) {
        let args = if let Plan::Constructor { supplied, .. } = state.plan {
            if supplied {
                core::slice::from_ref(&state.args[0])
            } else {
                &[]
            }
        } else {
            args
        };
        let step = pin!(jillclimb_string_builtin::call(
            host,
            budget,
            heap,
            state.method,
            Call {
                args,
                receiver: state.receiver,
                new_target: None
            }
        ))
        .await;
        return step.map(|step| WorkStep::Run(CallStep::Complete(step)));
    }
    if matches!(state.plan, Plan::Concat(_)) {
        let step = pin!(jillclimb_string_builtin::join(
            host,
            budget,
            heap,
            state.receiver,
            args
        ))
        .await;
        return step.map(|step| WorkStep::Run(CallStep::Complete(step)));
    }
    pin!(dispatch(host, budget, heap, ready)).await
}

async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    Ready(state): Ready,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Plan::Constructor {
        target: Some(target),
        supplied,
    } = state.plan
    {
        let value = supplied.then_some(state.args[0]);
        let Some(source) = Wrapper::new(host, budget, heap, value)? else {
            return Ok(TYPE);
        };
        let step = pin!(jillclimb_constructor_prototype::begin(
            host,
            budget,
            heap,
            target,
            Intrinsic::StringPrototype
        ))
        .await?;
        return match step {
            Prototype::Ready(prototype) => {
                let wrapper = pin!(source.create(host, budget, heap, prototype)).await?;
                Ok(WorkStep::Run(CallStep::Complete(wrapper)))
            }
            Prototype::Invoke(step) => suspend(heap, WorkStep::Run(step), |lookup| {
                Pending::Prototype(source, lookup)
            }),
        };
    }
    budget.charge_fuel(host, 1).await?;
    heap.check_value(state.receiver)?;
    let Some(source) = Text::new(state.receiver)? else {
        return Ok(TYPE);
    };
    let [first, second] = state.args;
    // Only an originally undefined argument selects a default. An
    // object can convert to the text "undefined" in either position.
    let optional_first = state.defined[0].then_some(first);
    let optional_second = state.defined[1].then_some(second);
    let result = match state.plan {
        Plan::Replace(method) => {
            let step = pin!(jillclimb_string_replace::replace(
                host, budget, heap, method, source, first, second
            ))
            .await?;
            return suspend(heap, step, Pending::Replace);
        }
        Plan::Normalize => {
            pin!(jillclimb_intl_builtin::normalize_text(
                host,
                budget,
                heap,
                source,
                optional_first
            ))
            .await
        }
        Plan::Split => {
            pin!(jillclimb_string_split::split(
                host,
                budget,
                heap,
                source,
                optional_first,
                second
            ))
            .await
        }
        Plan::Native | Plan::Constructor { .. } | Plan::Concat(_) | Plan::RegExp => {
            return Err(Fault::InvalidState);
        }
        Plan::Subject
        | Plan::Number
        | Plan::Range
        | Plan::Pad
        | Plan::Guarded(_)
        | Plan::Search
        | Plan::Attribute => {
            pin!(jillclimb_string_builtin::apply(
                host,
                budget,
                heap,
                state.method,
                source,
                first,
                optional_second
            ))
            .await
        }
    };
    result.map(|step| WorkStep::Run(CallStep::Complete(step)))
}
