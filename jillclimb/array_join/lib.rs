//! Array string methods, including ECMA-402 element invocations.
//! The native frame retains one primitive per element across guest calls.
//! Render the result in unpublished string storage after the last conversion.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use bigint_store::BigIntHost;
use buffers::BufferHost;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use coerce::Text;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{ArrayMethod, Intrinsic, TypedArrayMethod};
use length::Length;
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use typed_index::Index;
use value::{ObjectId, Value};
use view_access::Views;

const TYPE_ERROR: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));

type Step = WorkStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    JoinGetter(Value),
    JoinMethod,
    Tag(object_tag::Resume),
    Length(Receiver, bool, array_length::Resume),
    Separator(Receiver, usize, text_primitive::Resume),
    Collect(Join, Next),
}

#[derive(Clone, Copy, Debug)]
struct Join {
    receiver: Receiver,
    length: usize,
    separator: Value,
    locale: bool,
    index: usize,
    units: usize,
}

impl Join {
    fn prepare<H>(
        heap: &Heap<H>,
        receiver: Receiver,
        length: usize,
        separator: Value,
        locale: bool,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Some(text) = Text::new(separator)? else {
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
            separator,
            locale,
            index: 0,
            units,
        };
        Ok(Step::Prepare {
            slots: length,
            resume: Resume(Phase::Collect(state, Next::Ready)),
        })
    }

    /// Each indexed read, locale invocation and conversion is complete
    /// before the next index. No element is read a second time on resume.
    async fn collect<H>(
        mut self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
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
            budget.charge(host, Resource::Fuel, 1)?;
            input = match input {
                Input::Read => {
                    let get = pin!(self.read(views)).await?;
                    match get {
                        Some(Get::Getter(callee)) => {
                            return Ok(invoke(
                                callee,
                                self.receiver.value(),
                                Arguments::None,
                                Phase::Collect(self, Next::Element),
                            ));
                        }
                        Some(Get::Value(value)) => Input::Element(value),
                        None => Input::Element(Value::Undefined),
                    }
                }
                // Nullish elements contribute no text. A locale method or
                // coercion hook returning null or undefined does contribute text.
                Input::Element(Value::Null | Value::Undefined) => Input::Text(empty(heap)?),
                Input::Element(element) if self.locale => {
                    let name = b"toLocaleString".map(u16::from);
                    match pin!(access::named_v(host, budget, heap, element, &name)).await? {
                        Some(Get::Getter(callee)) => {
                            return Ok(invoke(
                                callee,
                                element,
                                Arguments::None,
                                Phase::Collect(self, Next::LocaleGetter(element)),
                            ));
                        }
                        Some(Get::Value(method)) => Input::Locale(element, method),
                        None => return Ok(TYPE_ERROR),
                    }
                }
                Input::Locale(element, method) => {
                    let Value::Object(callee) = method else {
                        return Ok(TYPE_ERROR);
                    };
                    if !heap.kind(callee)?.is_callable() {
                        return Ok(TYPE_ERROR);
                    }
                    return Ok(invoke(
                        callee,
                        element,
                        Arguments::Two([call.arg(0), call.arg(1)]),
                        Phase::Collect(self, Next::LocaleResult),
                    ));
                }
                Input::Element(value) | Input::Coerce(value) => {
                    let step = pin!(text_primitive::begin(host, budget, heap, value)).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return Ok(self.converting(step));
                    };
                    Input::Text(value)
                }
                Input::Text(value) => {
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
        pin!(self.render(host, views.budget, views.heap, registers)).await
    }

    async fn read<H>(&mut self, views: &mut Views<'_, H>) -> Result<Option<Get>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Integer-indexed access masks prototype properties even after a
        // resize or detach, including when borrowing Array.prototype.join.
        if let Value::Object(object) = self.receiver.value()
            && matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            let value = pin!(views.get(object, Index::At(self.index))).await?;
            return Ok(value.map(Get::Value));
        }
        let mut digits = [0; 20];
        let key = heap::index_units(self.index, &mut digits).ok_or(Fault::Overflow)?;
        pin!(
            self.receiver
                .lookup(views.host, views.budget, views.heap, key)
        )
        .await
    }

    fn converting(self, step: CallStep<text_primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|next| Resume(Phase::Collect(self, Next::Text(next)))))
    }

    async fn render<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        registers: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let separator = Text::new(self.separator)?.ok_or(Fault::InvalidState)?;
        pin!(heap.reserve(host, budget, 1, self.units)).await?;
        let id = heap.create_string(host, budget, self.units, |strings, mut dest, budget| {
            let separator = separator.units(strings)?;
            for (index, &value) in registers.iter().enumerate() {
                budget.charge(host, Resource::Fuel, 1)?;
                if index != 0 {
                    heap::copy(host, budget, separator, dest)?;
                    dest = dest.get_mut(separator.len()..).ok_or(Fault::Capacity)?;
                }
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                let units = text.units(strings)?;
                heap::copy(host, budget, units, dest)?;
                dest = dest.get_mut(units.len()..).ok_or(Fault::Capacity)?;
            }
            if !dest.is_empty() {
                return Err(Fault::InvalidState);
            }
            Ok(self.units)
        })?;
        Ok(returned(Value::String(id)))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Ready,
    Element,
    LocaleGetter(Value),
    LocaleResult,
    Text(text_primitive::Resume),
}

enum Input {
    Read,
    Element(Value),
    Locale(Value, Value),
    Coerce(Value),
    Text(Value),
}

pub const fn handles(method: ArrayMethod) -> bool {
    matches!(
        method,
        ArrayMethod::Join | ArrayMethod::ToLocaleString | ArrayMethod::ToString
    )
}

pub const fn handles_typed(method: TypedArrayMethod) -> bool {
    matches!(
        method,
        TypedArrayMethod::Join | TypedArrayMethod::ToLocaleString
    )
}

/// Typed methods validate and sample the internal length before converting
/// the separator. Generic Array methods read the public length instead.
pub async fn begin_typed<H>(
    views: &mut Views<'_, H>,
    method: TypedArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    views.budget.charge(views.host, Resource::Fuel, 1)?;
    if !handles_typed(method) {
        return Err(Fault::Unsupported);
    }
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
        method == TypedArrayMethod::ToLocaleString,
        call.arg(0),
        array_length::Step::Length(count)
    ))
    .await
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    if !handles(method) {
        return Err(Fault::Unsupported);
    }
    let Some(mut receiver) = Receiver::new(call.receiver) else {
        return Ok(TYPE_ERROR);
    };
    if method == ArrayMethod::ToString {
        let name = b"join".map(u16::from);
        let property = pin!(receiver.lookup(host, budget, heap, &name)).await?;
        let value = receiver.value();
        return match property.unwrap_or(Get::Value(Value::Undefined)) {
            Get::Getter(callee) => Ok(invoke(
                callee,
                value,
                Arguments::None,
                Phase::JoinGetter(value),
            )),
            Get::Value(method) => pin!(string(host, budget, heap, value, method)).await,
        };
    }
    let locale = method == ArrayMethod::ToLocaleString;
    let step = pin!(array_length::of(host, budget, heap, &mut receiver)).await?;
    pin!(length(
        host,
        budget,
        heap,
        receiver,
        locale,
        call.arg(0),
        step
    ))
    .await
}

pub async fn resume<H>(
    views: &mut Views<'_, H>,
    call: Call<'_>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = views.host;
    let budget = &mut *views.budget;
    let heap = &mut *views.heap;
    budget.charge(host, Resource::Fuel, 1)?;
    let expected = if let Phase::Collect(state, _) = resume.0 {
        state.length
    } else {
        0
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
    match resume.0 {
        Phase::JoinMethod => Ok(returned(value)),
        Phase::JoinGetter(object) => pin!(string(host, budget, heap, object, value)).await,
        Phase::Tag(next) => {
            let step = pin!(object_tag::resume(host, budget, heap, next, Ok(value))).await?;
            Ok(Step::Run(step.map_resume(|next| Resume(Phase::Tag(next)))))
        }
        Phase::Length(receiver, locale, next) => {
            let step = pin!(array_length::resume(host, budget, heap, next, Ok(value))).await?;
            pin!(length(
                host,
                budget,
                heap,
                receiver,
                locale,
                call.arg(0),
                step
            ))
            .await
        }
        Phase::Separator(receiver, length, next) => {
            let step = pin!(text_primitive::resume(host, budget, heap, next, Ok(value))).await?;
            separator(heap, receiver, length, step)
        }
        Phase::Collect(state, next) => {
            let input = match next {
                Next::Ready if matches!(value, Value::Undefined) => Input::Read,
                Next::Ready => return Err(Fault::InvalidState),
                Next::Element => Input::Element(value),
                Next::LocaleGetter(element) => Input::Locale(element, value),
                Next::LocaleResult => Input::Coerce(value),
                Next::Text(next) => {
                    let step =
                        pin!(text_primitive::resume(host, budget, heap, next, Ok(value))).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        return Ok(state.converting(step));
                    };
                    Input::Text(value)
                }
            };
            pin!(state.collect(views, call, registers, input)).await
        }
    }
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    receiver: Receiver,
    locale: bool,
    argument: Value,
    step: array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let length = match step {
        array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|next| Resume(Phase::Length(receiver, locale, next))),
            ));
        }
        array_length::Step::Length(length) => length.get(),
    };
    if locale || matches!(argument, Value::Undefined) {
        // The embedder's deterministic English list separator is a comma.
        let comma = Value::String(string_unit::id(u16::from(b',')));
        Join::prepare(heap, receiver, length, comma, locale)
    } else {
        let step = pin!(text_primitive::begin(host, budget, heap, argument)).await?;
        separator(heap, receiver, length, step)
    }
}

fn separator<H>(
    heap: &Heap<H>,
    receiver: Receiver,
    length: usize,
    step: CallStep<text_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Run(step.map_resume(|next| {
            Resume(Phase::Separator(receiver, length, next))
        })));
    };
    Join::prepare(heap, receiver, length, value, false)
}

/// The immutable string data of %String.prototype% is the empty string.
/// Reusing its handle leaves no temporary heap entry for a missing element.
fn empty<H>(heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let root = heap.intrinsic(Intrinsic::StringPrototype)?;
    let ObjectKind::String(id) = heap.kind(root)? else {
        return Err(Fault::InvalidState);
    };
    Ok(Value::String(id))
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
        let object = pin!(to_object::to_object(host, budget, heap, receiver))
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
    let step = pin!(object_tag::begin(host, budget, heap, receiver)).await?;
    Ok(Step::Run(step.map_resume(|next| Resume(Phase::Tag(next)))))
}

const fn invoke(callee: ObjectId, receiver: Value, args: Arguments, next: Phase) -> Step {
    Step::Run(CallStep::Call {
        callee,
        receiver,
        args,
        resume: Resume(next),
    })
}

const fn returned(value: Value) -> Step {
    Step::Run(CallStep::Complete(BuiltinStep::Return(value)))
}
