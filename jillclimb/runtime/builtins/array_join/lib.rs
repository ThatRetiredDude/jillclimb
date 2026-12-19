//! Array string methods, including ECMA-402 element invocations.
//! The native frame retains one primitive per element across guest calls.
//! Render the result in unpublished string storage after the last conversion.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_join_text::empty;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

const TYPE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

const NOT_CALLABLE: &str = "element's toLocaleString must be a function";

type Step = WorkStep<Phase>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    ToString,
    Render(Render),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Render {
    Join,
    ToLocaleString,
}

impl Render {
    fn capture(self, call: Call<'_>) -> Format {
        match self {
            Self::Join => Format::Separator(call.arg(0)),
            Self::ToLocaleString => Format::Locale([call.arg(0), call.arg(1)]),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Format {
    Separator(Value),
    Locale([Value; 2]),
}

impl Format {
    fn separator(self) -> Value {
        match self {
            Self::Separator(value) => value,
            // The embedder's deterministic English list separator is a comma.
            Self::Locale(_) => comma(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Phase>);

#[derive(Clone, Copy, Debug)]
enum Phase {
    JoinGetter(Value),
    JoinMethod,
    Tag(jillclimb_object_tag::Resume),
    Length(Receiver, Format, jillclimb_array_length::Resume),
    Separator(Receiver, usize, jillclimb_text_primitive::Resume),
    Collect(Join, Format, Next),
    LocaleGetter(Join, [Value; 2], Value),
}

#[derive(Clone, Copy, Debug)]
struct Join {
    receiver: Receiver,
    length: usize,
    index: usize,
    units: usize,
}

impl Join {
    fn prepare<H>(
        heap: &Heap<H>,
        receiver: Receiver,
        length: usize,
        format: Format,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(text) = Text::new(format.separator())? else {
            return Ok(TYPE_ERROR);
        };
        // Even an empty list converts the separator.
        if length == 0 {
            return Ok(returned(empty(heap)?));
        }
        let width = text.units(heap.strings()?)?.len();
        let units = width
            .checked_mul(length.saturating_sub(1))
            .ok_or(Fault::Overflow)?;
        let state = Self {
            receiver,
            length,
            index: 0,
            units,
        };
        Ok(Step::Prepare {
            slots: length,
            resume: Phase::Collect(state, format, Next::Ready),
        })
    }

    /// Each indexed read, locale invocation and conversion is complete
    /// before the next index. No element is read a second time on resume.
    async fn collect<H>(
        mut self,
        views: &mut Views<'_, H>,
        format: Format,
        registers: &mut [Value],
        mut input: Input,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let host = views.host;
        while self.index < self.length {
            let budget = &mut *views.budget;
            let heap = &mut *views.heap;
            budget.charge_fuel(host, 1).await?;
            input = match (input, format) {
                (Input::Read, _) => {
                    let step = pin!(self.read(views)).await?;
                    match step {
                        CallStep::Complete(BuiltinStep::Return(value)) => Input::Element(value),
                        step @ (CallStep::Complete(_)
                        | CallStep::Call { .. }
                        | CallStep::Forward { .. }) => {
                            // Dense reads can suspend only for Get.
                            return Ok(Step::Run(
                                step.map_resume(|()| Phase::Collect(self, format, Next::Element)),
                            ));
                        }
                    }
                }
                // Nullish elements contribute no text. A locale method or
                // coercion hook returning null or undefined does contribute text.
                (Input::Element(Value::Null | Value::Undefined), _) => Input::Text(empty(heap)?),
                (Input::Element(element), Format::Locale(args)) => {
                    let name = b"toLocaleString".map(u16::from);
                    let step = pin!(jillclimb_proxy_trap::read_named_v(
                        host, budget, heap, element, &name
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(method)) = step else {
                        return Ok(Step::Run(
                            step.map_resume(|()| Phase::LocaleGetter(self, args, element)),
                        ));
                    };
                    return pin!(self.locale(views, args, element, method)).await;
                }
                (Input::Element(value) | Input::Coerce(value), _) => {
                    let step =
                        pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return Ok(self.converting(format, step));
                    };
                    Input::Text(value)
                }
                (Input::Text(value), _) => {
                    let Some(text) = Text::new(value)? else {
                        return Ok(TYPE_ERROR);
                    };
                    self.units = self
                        .units
                        .checked_add(text.units(heap.strings()?)?.len())
                        .ok_or(Fault::Overflow)?;
                    *registers.get_mut(self.index).ok_or(Fault::Capacity)? = value;
                    self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
                    Input::Read
                }
            }
        }
        let value = pin!(jillclimb_join_text::render(
            host,
            views.budget,
            views.heap,
            format.separator(),
            self.units,
            registers
        ))
        .await?;
        Ok(returned(value))
    }

    async fn locale<H>(
        self,
        views: &mut Views<'_, H>,
        args: [Value; 2],
        element: Value,
        method: Value,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if let Value::Object(callee) = method
            && views.heap.kind(callee)?.is_callable()
        {
            return Ok(invoke(
                callee,
                element,
                Arguments::Two(args),
                Phase::Collect(self, Format::Locale(args), Next::LocaleResult),
            ));
        }
        pin!(type_error(
            views.host,
            views.budget,
            views.heap,
            NOT_CALLABLE
        ))
        .await
    }

    async fn read<H>(&mut self, views: &mut Views<'_, H>) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Integer-indexed access masks prototype properties even after a
        // resize or detach, including when borrowing Array.prototype.join.
        if let Value::Object(object) = self.receiver.value()
            && matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            let value = pin!(views.get(object, Index::At(self.index))).await?;
            return Ok(CallStep::Complete(BuiltinStep::Return(
                value.unwrap_or(Value::Undefined),
            )));
        }
        pin!(jillclimb_array_read::get(
            views.host,
            views.budget,
            views.heap,
            &mut self.receiver,
            self.index
        ))
        .await
    }

    fn converting(self, format: Format, step: CallStep<jillclimb_text_primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|next| Phase::Collect(self, format, Next::Text(next))))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Ready,
    Element,
    LocaleResult,
    Text(jillclimb_text_primitive::Resume),
}

enum Input {
    Read,
    Element(Value),
    Coerce(Value),
    Text(Value),
}

fn comma() -> Value {
    Value::String(jillclimb_string_unit::id(u16::from(b',')))
}

/// Typed methods validate and sample the internal length before converting
/// the separator. Generic Array methods read the public length instead.
pub async fn begin_typed<H>(
    views: &mut Views<'_, H>,
    method: Render,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.heap.check_payer(views.budget)?;
    let step = pin!(start_typed(views, method, call)).await?;
    step.try_map_resume(|next| views.heap.suspend_getter(next).map(Resume))
}

async fn start_typed<H>(
    views: &mut Views<'_, H>,
    method: Render,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge_fuel(views.host, 1).await?;
    let Value::Object(object) = call.receiver else {
        return Ok(TYPE_ERROR);
    };
    if call.new_target.is_some()
        || !matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
    {
        return Ok(TYPE_ERROR);
    }
    let indexed = views.indexed(object)?;
    let shape = indexed.backing.shape;
    if indexed.view.bounds(shape).is_err() {
        return Ok(TYPE_ERROR);
    }
    let count = Length::new(indexed.view.length(shape)).ok_or(Fault::Overflow)?;
    pin!(length(
        views.host,
        views.budget,
        views.heap,
        Receiver::from(object),
        method.capture(call),
        jillclimb_array_length::Step::Length(count)
    ))
    .await
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let step = pin!(start(host, budget, heap, method, call)).await?;
    step.try_map_resume(|next| heap.suspend_getter(next).map(Resume))
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: Method,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let Some(mut receiver) = Receiver::new(call.receiver) else {
        if method == Method::Render(Render::ToLocaleString) {
            return pin!(type_error(
                host,
                budget,
                heap,
                "Array.prototype.toLocaleString: 'this' is null or undefined"
            ))
            .await;
        }
        return Ok(TYPE_ERROR);
    };
    let Method::Render(render) = method else {
        let name = b"join".map(u16::from);
        let step = pin!(receiver.get(host, budget, heap, &name)).await?;
        let value = receiver.value();
        let CallStep::Complete(BuiltinStep::Return(method)) = step else {
            return Ok(Step::Run(step.map_resume(|()| Phase::JoinGetter(value))));
        };
        return pin!(string(host, budget, heap, value, method)).await;
    };
    let step = pin!(jillclimb_array_length::of(
        host,
        budget,
        heap,
        &mut receiver
    ))
    .await?;
    pin!(length(
        host,
        budget,
        heap,
        receiver,
        render.capture(call),
        step
    ))
    .await
}

pub async fn resume<H>(
    views: &mut Views<'_, H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.heap.check_payer(views.budget)?;
    let phase = resume.0.enter(views.heap)?;
    let step = pin!(advance(views, registers, phase, result)).await?;
    step.try_map_resume(|next| views.heap.suspend_getter(next).map(Resume))
}

async fn advance<H>(
    views: &mut Views<'_, H>,
    registers: &mut [Value],
    phase: Phase,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = views.host;
    let budget = &mut *views.budget;
    let heap = &mut *views.heap;
    budget.charge_fuel(host, 1).await?;
    let expected = match phase {
        Phase::Collect(state, ..) | Phase::LocaleGetter(state, ..) => state.length,
        Phase::JoinMethod
        | Phase::JoinGetter(_)
        | Phase::Tag(_)
        | Phase::Length(..)
        | Phase::Separator(..) => 0,
    };
    if registers.len() != expected {
        return Err(Fault::Capacity);
    }
    let value = match result {
        Ok(value) => value,
        Err(thrown) => {
            heap.check_value(thrown)?;
            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(thrown))));
        }
    };
    heap.check_value(value)?;
    match phase {
        Phase::JoinMethod => Ok(returned(value)),
        Phase::JoinGetter(object) => pin!(string(host, budget, heap, object, value)).await,
        Phase::Tag(next) => {
            let step = pin!(jillclimb_object_tag::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            Ok(Step::Run(step.map_resume(Phase::Tag)))
        }
        Phase::Length(receiver, format, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            pin!(length(host, budget, heap, receiver, format, step)).await
        }
        Phase::Separator(receiver, length, next) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            separator(heap, receiver, length, step)
        }
        Phase::LocaleGetter(state, args, element) => {
            pin!(state.locale(views, args, element, value)).await
        }
        Phase::Collect(state, format, next) => {
            let input = match next {
                Next::Ready if matches!(value, Value::Undefined) => Input::Read,
                Next::Ready => return Err(Fault::InvalidState),
                Next::Element => Input::Element(value),
                Next::LocaleResult => Input::Coerce(value),
                Next::Text(next) => {
                    let step = pin!(jillclimb_text_primitive::resume(
                        host,
                        budget,
                        heap,
                        next,
                        Ok(value)
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return Ok(state.converting(format, step));
                    };
                    Input::Text(value)
                }
            };
            pin!(state.collect(views, format, registers, input)).await
        }
    }
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Receiver,
    format: Format,
    step: jillclimb_array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        jillclimb_array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|next| Phase::Length(receiver, format, next)),
            ));
        }
        jillclimb_array_length::Step::Length(length) => length.get(),
    };
    match format {
        Format::Locale(_) => Join::prepare(heap, receiver, length, format),
        Format::Separator(Value::Undefined) => {
            Join::prepare(heap, receiver, length, Format::Separator(comma()))
        }
        Format::Separator(argument) => {
            let step = pin!(jillclimb_text_primitive::begin(
                host, budget, heap, argument
            ))
            .await?;
            separator(heap, receiver, length, step)
        }
    }
}

fn separator<H>(
    heap: &Heap<H>,
    receiver: Receiver,
    length: usize,
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Run(
            step.map_resume(|next| Phase::Separator(receiver, length, next)),
        ));
    };
    Join::prepare(heap, receiver, length, Format::Separator(value))
}

async fn string<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Value,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Value::Object(callee) = value
        && heap.kind(callee)?.is_callable()
    {
        let object = pin!(jillclimb_to_object::to_object(host, budget, heap, receiver))
            .await?
            .ok_or(Fault::InvalidState)?;
        return Ok(invoke(
            callee,
            Value::Object(object),
            Arguments::None,
            Phase::JoinMethod,
        ));
    }
    // Use the original intrinsic. Guest assignments to Object.prototype.toString
    // cannot change this fallback, including its computed @@toStringTag.
    let step = pin!(jillclimb_object_tag::begin(host, budget, heap, receiver)).await?;
    Ok(Step::Run(step.map_resume(Phase::Tag)))
}

const fn invoke(callee: ObjectId, receiver: Value, args: Arguments, next: Phase) -> Step {
    Step::Run(CallStep::Call {
        callee,
        receiver,
        args,
        resume: next,
    })
}

const fn returned(value: Value) -> Step {
    Step::Run(CallStep::Complete(BuiltinStep::Return(value)))
}

async fn type_error<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    message: &'static str,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let diagnostic = jillclimb_error_object::Diagnostic::Type(message);
    let id = pin!(diagnostic.create(host, budget, heap)).await?;
    Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(
        Value::Object(id),
    ))))
}
