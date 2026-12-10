//! Resumable String built-ins. Complete each observable conversion before
//! reading the next operand, then dispatch the resulting primitives.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::{Text, to_number};
use jillclimb_constructor_prototype::Step as Prototype;
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Intrinsic, StringMethod};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_string_builtin::Wrapper;
use jillclimb_value::Value;

const TYPE: WorkStep<Resume> =
    WorkStep::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

/// The VM owns the original arguments. Only completed conversions and
/// the pending operation are saved on the metered guest stack.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Pending);

#[derive(Clone, Copy, Debug)]
enum Pending {
    Convert(State, Conversion),
    Prototype(Wrapper),
    Replace(jillclimb_string_replace::Resume),
    Case(jillclimb_string_case::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Conversion {
    Number(jillclimb_primitive::Resume),
    Text(jillclimb_text_primitive::Resume),
    Pattern(jillclimb_string_regexp::Resume),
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
            Stage::Hook | Stage::RejectRegExp | Stage::Finish => return Err(Fault::InvalidState),
        };
        Ok(())
    }

    fn primitive(self, step: CallStep<jillclimb_primitive::Resume>) -> WorkStep<Resume> {
        WorkStep::Run(
            step.map_resume(|pending| Resume(Pending::Convert(self, Conversion::Number(pending)))),
        )
    }

    fn text(self, step: CallStep<jillclimb_text_primitive::Resume>) -> WorkStep<Resume> {
        WorkStep::Run(
            step.map_resume(|pending| Resume(Pending::Convert(self, Conversion::Text(pending)))),
        )
    }

    fn pattern(self, step: CallStep<jillclimb_string_regexp::Resume>) -> WorkStep<Resume> {
        WorkStep::Run(
            step.map_resume(|pending| Resume(Pending::Convert(self, Conversion::Pattern(pending)))),
        )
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
    Hook,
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
    single(pin!(begin_work(host, budget, heap, method, call)).await?)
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
    single(
        pin!(resume_work(
            host,
            budget,
            heap,
            call,
            &mut [],
            resume,
            result
        ))
        .await?,
    )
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
    method: StringMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    if method != StringMethod::Constructor && call.new_target.is_some() {
        return Ok(TYPE);
    }
    if jillclimb_string_case::handles(method) {
        let step = pin!(jillclimb_string_case::begin(
            host, budget, heap, method, call
        ))
        .await?;
        return Ok(WorkStep::Run(
            step.map_resume(|pending| Resume(Pending::Case(pending))),
        ));
    }
    let receiver = call.receiver;
    let args = [call.arg(0), call.arg(1)];
    let plan = Plan::of(method);
    let first_object = matches!(args[0], Value::Object(_));
    let first = matches!(args[0], Value::Object(_) | Value::BigInt(_));
    let converting = first || (call.new_target.is_some() && !call.args.is_empty());
    let stage = if matches!(plan, Plan::Constructor) && converting {
        Stage::FirstString
    } else if matches!(plan, Plan::Native | Plan::Constructor) {
        Stage::Finish
    } else if matches!(receiver, Value::Undefined | Value::Null) {
        // RequireObjectCoercible precedes argument conversion and symbol hooks.
        let detail = if matches!(receiver, Value::Null) {
            "null cannot be converted to an object"
        } else {
            "undefined cannot be converted to an object"
        };
        let error = pin!(Diagnostic::Type(detail).create(host, budget, heap)).await?;
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
            Value::Object(error),
        ))));
    } else if matches!(plan, Plan::RegExp)
        || (matches!(plan, Plan::Replace | Plan::Split) && first_object)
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
        stage,
    };
    pin!(advance(host, budget, heap, state, call, None)).await
}

pub async fn resume_work<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    match resume.0 {
        Pending::Case(pending) => {
            let step = pin!(jillclimb_string_case::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            Ok(WorkStep::Run(
                step.map_resume(|pending| Resume(Pending::Case(pending))),
            ))
        }
        Pending::Replace(pending) => {
            let step = pin!(jillclimb_string_replace::resume(
                host, budget, heap, call, registers, pending, result
            ))
            .await?;
            Ok(step.map_resume(|pending| Resume(Pending::Replace(pending))))
        }
        Pending::Prototype(source) => {
            let value = match result {
                Err(thrown) => {
                    return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
                        thrown,
                    ))));
                }
                Ok(value) => value,
            };
            let target = call.new_target.ok_or(Fault::InvalidState)?;
            let Some(prototype) = jillclimb_constructor_prototype::finish(
                host,
                budget,
                heap,
                target,
                value,
                Intrinsic::StringPrototype,
            )?
            else {
                return Ok(TYPE);
            };
            let wrapper = pin!(source.create(host, budget, heap, prototype)).await?;
            Ok(WorkStep::Run(CallStep::Complete(wrapper)))
        }
        Pending::Convert(state, pending) => {
            pin!(convert(host, budget, heap, state, call, pending, result)).await
        }
    }
}

async fn convert<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: State,
    call: Call<'_>,
    conversion: Conversion,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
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
                Some(value)
            } else {
                return Ok(state.primitive(step));
            }
        }
        Conversion::Text(pending) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host, budget, heap, pending, result
            ))
            .await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                Some(value)
            } else {
                return Ok(state.text(step));
            }
        }
        Conversion::Pattern(pending) => {
            if let Some(step) = pin!(jillclimb_string_regexp::resume(
                host, budget, heap, pending, call, result
            ))
            .await?
            {
                return Ok(state.pattern(step));
            }
            None
        }
    };
    pin!(advance(host, budget, heap, state, call, converted)).await
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut state: State,
    call: Call<'_>,
    mut converted: Option<Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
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
                state.stage = if matches!(state.stage, Stage::Hook) {
                    Stage::Subject
                } else {
                    Stage::FirstString
                };
                if let Some(step) = pin!(jillclimb_string_regexp::begin(
                    host,
                    budget,
                    heap,
                    state.method,
                    call
                ))
                .await?
                {
                    return Ok(state.pattern(step));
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
                return Ok(state.text(step));
            }
        } else if matches!(value, Value::Object(_)) {
            let step = pin!(jillclimb_primitive::begin(host, budget, heap, value, hint)).await?;
            if let CallStep::Complete(BuiltinStep::Return(value)) = step {
                value
            } else {
                return Ok(state.primitive(step));
            }
        } else {
            value
        };
        let value = if hint == Hint::Number {
            let Some(number) = to_number(host, budget, heap, value)? else {
                return Ok(TYPE);
            };
            Value::Number(number)
        } else if matches!(value, Value::Symbol(_)) {
            return Ok(TYPE);
        } else {
            // Preserve the immutable primitive across the remaining
            // conversions. No intermediate spelling needs a heap slot.
            value
        };
        state.apply(heap, value)?;
    }
    pin!(dispatch(host, budget, heap, state, call)).await
}

async fn dispatch<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    state: State,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Some(target) = call.new_target {
        if !matches!(state.plan, Plan::Constructor) {
            return Err(Fault::InvalidState);
        }
        let value = (!call.args.is_empty()).then_some(state.args[0]);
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
            Prototype::Invoke(step) => Ok(WorkStep::Run(
                step.map_resume(|()| Resume(Pending::Prototype(source))),
            )),
        };
    }
    if matches!(state.plan, Plan::Native | Plan::Constructor) {
        let args = if matches!(state.plan, Plan::Constructor) && !call.args.is_empty() {
            &state.args
        } else {
            call.args
        };
        let step = pin!(jillclimb_string_builtin::call(
            host,
            budget,
            heap,
            state.method,
            Call { args, ..call }
        ))
        .await?;
        return Ok(WorkStep::Run(CallStep::Complete(step)));
    }
    if state.method == StringMethod::Concat {
        let step = pin!(jillclimb_string_builtin::join(
            host,
            budget,
            heap,
            state.receiver,
            call.args
        ))
        .await?;
        return Ok(WorkStep::Run(CallStep::Complete(step)));
    }
    budget.charge_fuel(host, 1).await?;
    heap.check_value(state.receiver)?;
    let Some(source) = Text::new(state.receiver)? else {
        return Ok(TYPE);
    };
    let [first, second] = state.args;
    // Only an originally undefined argument selects a default. An
    // object can convert to the text "undefined" in either position.
    let optional_first = (!matches!(call.arg(0), Value::Undefined)).then_some(first);
    let optional_second = (!matches!(call.arg(1), Value::Undefined)).then_some(second);
    let result = match state.plan {
        Plan::Replace => {
            let step = pin!(jillclimb_string_replace::replace(
                host,
                budget,
                heap,
                state.method,
                source,
                first,
                second
            ))
            .await?;
            return Ok(step.map_resume(|pending| Resume(Pending::Replace(pending))));
        }
        Plan::Normalize => {
            pin!(jillclimb_intl_builtin::normalize_text(
                host,
                budget,
                heap,
                source,
                optional_first
            ))
            .await?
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
            .await?
        }
        Plan::Native | Plan::Constructor | Plan::RegExp => return Err(Fault::InvalidState),
        Plan::Subject
        | Plan::Number
        | Plan::Range
        | Plan::Pad
        | Plan::Guarded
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
            .await?
        }
    };
    Ok(WorkStep::Run(CallStep::Complete(result)))
}
