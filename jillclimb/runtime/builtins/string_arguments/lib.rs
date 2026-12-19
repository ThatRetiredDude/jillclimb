//! Convert variadic String operands in order. Only completed primitives
//! enter the VM's register window, which expires with the guest frame.
#![no_std]

use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::StringMethod;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_string_builtin::{CodeNumbers, Codes};
use jillclimb_value::Value;

const TYPE: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
type Step = WorkStep<Pending>;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Concat,
    Raw,
    Codes(Codes),
}

impl Method {
    pub const fn select(method: StringMethod) -> Option<Self> {
        if matches!(method, StringMethod::Concat) {
            Some(Self::Concat)
        } else if matches!(method, StringMethod::Raw) {
            Some(Self::Raw)
        } else if matches!(method, StringMethod::FromCharCode) {
            Some(Self::Codes(Codes::Units))
        } else if matches!(method, StringMethod::FromCodePoint) {
            Some(Self::Codes(Codes::Points))
        } else {
            None
        }
    }
}

/// No borrowed heap data or partially joined string survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume {
    arguments: PendingGetter<usize>,
    pending: Pending,
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Subject(jillclimb_text_primitive::Resume),
    Raw,
    Length(Receiver, jillclimb_array_length::Resume),
    Prepare(Parts),
    Element(Parts),
    Number(Parts, jillclimb_primitive::Resume),
    Text(Parts, jillclimb_text_primitive::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Parts {
    output: Output,
    count: usize,
    next: usize,
}

impl Parts {
    const fn prepare(output: Output, count: usize) -> Step {
        let parts = Self {
            output,
            count,
            next: 0,
        };
        Step::Prepare {
            slots: count,
            resume: Pending::Prepare(parts),
        }
    }

    async fn operand<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let index = if let Output::Raw {
            object,
            substitutions,
        } = &mut self.output
        {
            // Alternate literals and available substitutions. Once all
            // substitutions are used, every remaining slot is a literal.
            let pair = self.next >> 1;
            if pair < *substitutions && !self.next.is_multiple_of(2) {
                pair.checked_add(1).ok_or(Fault::Overflow)?
            } else {
                let index = self
                    .next
                    .checked_sub(pair.min(*substitutions))
                    .ok_or(Fault::InvalidState)?;
                let mut digits = [0; 20];
                let name =
                    jillclimb_heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?;
                return pin!(object.get(host, budget, heap, name)).await;
            }
        } else {
            self.next
        };
        let value = *args.get(index).ok_or(Fault::InvalidState)?;
        Ok(CallStep::Complete(BuiltinStep::Return(value)))
    }

    fn number(self, step: CallStep<jillclimb_primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|pending| Pending::Number(self, pending)))
    }

    fn text(self, step: CallStep<jillclimb_text_primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|pending| Pending::Text(self, pending)))
    }

    fn save<E>(&mut self, registers: &mut [Value], value: Value) -> Result<(), Fault<E>> {
        *registers.get_mut(self.next).ok_or(Fault::Capacity)? = value;
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }

    async fn collect<'r, H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        registers: &'r mut [Value],
        mut received: Option<Value>,
    ) -> Result<Collected<'r>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if registers.len() != self.count {
            return Err(Fault::Capacity);
        }
        // Detect each abrupt conversion before reading the next operand.
        if let Output::Codes(codes) = self.output {
            let mut numbers = CodeNumbers::new(host, budget, heap)?;
            while self.next < self.count {
                numbers.visit().await?;
                let mut value = match received.take() {
                    Some(value) => value,
                    None => *args.get(self.next).ok_or(Fault::InvalidState)?,
                };
                if matches!(value, Value::Object(_)) {
                    let step = pin!(jillclimb_primitive::begin(
                        host,
                        budget,
                        heap,
                        value,
                        Hint::Number
                    ))
                    .await?;
                    let CallStep::Complete(BuiltinStep::Return(number)) = step else {
                        return Ok(Collected::Step(self.number(step)));
                    };
                    // Guest conversion can grow the heap. Retire the old
                    // view and start a new pass over immutable operands.
                    numbers = CodeNumbers::new(host, budget, heap)?;
                    value = number;
                }
                let Some(number) = pin!(numbers.convert(value)).await? else {
                    return Ok(Collected::Step(TYPE));
                };
                if codes.point(number).is_none() {
                    return Ok(Collected::Step(RANGE));
                }
                self.save(registers, Value::Number(number))?;
            }
        } else {
            while self.next < self.count {
                budget.charge_fuel(host, 1).await?;
                let mut value = if let Some(value) = received.take() {
                    value
                } else {
                    let got = pin!(self.operand(host, budget, heap, args)).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = got else {
                        return Ok(Collected::Step(Step::Run(
                            got.map_resume(|()| Pending::Element(self)),
                        )));
                    };
                    value
                };
                if matches!(value, Value::Object(_) | Value::BigInt(_)) {
                    let step =
                        pin!(jillclimb_text_primitive::begin(host, budget, heap, value)).await?;
                    let CallStep::Complete(BuiltinStep::Return(text)) = step else {
                        return Ok(Collected::Step(self.text(step)));
                    };
                    value = text;
                }
                if Text::new(value)?.is_none() {
                    return Ok(Collected::Step(TYPE));
                }
                self.save(registers, value)?;
            }
        }
        Ok(Collected::Ready(self.output, registers))
    }
}

#[derive(Clone, Copy, Debug)]
enum Output {
    Codes(Codes),
    Concat(Value),
    Raw {
        object: Receiver,
        substitutions: usize,
    },
}

/// Only a complete collection can lend the converted register slice.
/// Release the conversion stack before allocating the resulting string.
enum Collected<'r> {
    Step(Step),
    Ready(Output, &'r [Value]),
}

impl Output {
    async fn arguments<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        for &arg in args {
            budget.charge_fuel(host, 1).await?;
            if matches!(arg, Value::Object(_))
                || (matches!(self, Self::Codes(_)) && matches!(arg, Value::String(_)))
                || (matches!(self, Self::Concat(_)) && matches!(arg, Value::BigInt(_)))
            {
                return Ok(Parts::prepare(self, args.len()));
            }
        }
        pin!(self.finish(host, budget, heap, args))
            .await
            .map(|result| Step::Run(CallStep::Complete(result)))
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
    ) -> Result<BuiltinStep, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let call = Call {
            receiver: Value::Undefined,
            args,
            new_target: None,
        };
        match self {
            Self::Codes(codes) => {
                let method = match codes {
                    Codes::Units => StringMethod::FromCharCode,
                    Codes::Points => StringMethod::FromCodePoint,
                };
                pin!(jillclimb_string_builtin::call(
                    host, budget, heap, method, call
                ))
                .await
            }
            Self::Concat(subject) => {
                pin!(jillclimb_string_builtin::join(
                    host, budget, heap, subject, args
                ))
                .await
            }
            Self::Raw { .. } => match args.split_first() {
                Some((&first, rest)) => {
                    pin!(jillclimb_string_builtin::join(
                        host, budget, heap, first, rest
                    ))
                    .await
                }
                None => {
                    pin!(jillclimb_string_builtin::call(
                        host,
                        budget,
                        heap,
                        StringMethod::Constructor,
                        call
                    ))
                    .await
                }
            },
        }
    }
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
    step.try_map_resume(|pending| {
        Ok(Resume {
            arguments: heap.suspend_getter(call.args.len())?,
            pending,
        })
    })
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
        return Ok(TYPE);
    }
    match method {
        Method::Concat => {
            if matches!(call.receiver, Value::Undefined | Value::Null) {
                return Ok(TYPE);
            }
            let step = pin!(jillclimb_text_primitive::begin(
                host,
                budget,
                heap,
                call.receiver
            ))
            .await?;
            pin!(subject(host, budget, heap, call.args, step)).await
        }
        Method::Raw => {
            let Some(mut template) = Receiver::new(call.arg(0)) else {
                return Ok(TYPE);
            };
            let name = b"raw".map(u16::from);
            let got = pin!(template.get(host, budget, heap, &name)).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = got else {
                return Ok(Step::Run(got.map_resume(|()| Pending::Raw)));
            };
            pin!(literals(host, budget, heap, call.args, value)).await
        }
        Method::Codes(codes) => {
            pin!(Output::Codes(codes).arguments(host, budget, heap, call.args)).await
        }
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let arguments = resume.arguments;
    if arguments.enter(heap)? != args.len() {
        return Err(Fault::InvalidState);
    }
    let step = pin!(advance(
        host,
        budget,
        heap,
        args,
        registers,
        resume.pending,
        result
    ))
    .await?;
    match step {
        Collected::Step(step) => Ok(step.map_resume(|pending| Resume { arguments, pending })),
        Collected::Ready(output, converted) => pin!(output.finish(host, budget, heap, converted))
            .await
            .map(|result| WorkStep::Run(CallStep::Complete(result))),
    }
}

async fn advance<'r, H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    registers: &'r mut [Value],
    pending: Pending,
    result: Result<Value, Value>,
) -> Result<Collected<'r>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    if matches!(pending, Pending::Prepare(_)) && !matches!(result, Ok(Value::Undefined)) {
        return Err(Fault::InvalidState);
    }
    let value = match result {
        Ok(value) => value,
        Err(value) => {
            heap.check_value(value)?;
            return Ok(Collected::Step(Step::Run(CallStep::Complete(
                BuiltinStep::Throw(value),
            ))));
        }
    };
    heap.check_value(value)?;
    let (parts, received) = match pending {
        Pending::Raw => {
            return pin!(literals(host, budget, heap, args, value))
                .await
                .map(Collected::Step);
        }
        Pending::Length(object, pending) => {
            let got = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            return pin!(length(host, budget, heap, args, object, got))
                .await
                .map(Collected::Step);
        }
        Pending::Subject(pending) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            return pin!(subject(host, budget, heap, args, step))
                .await
                .map(Collected::Step);
        }
        Pending::Prepare(parts) => (parts, None),
        Pending::Element(parts) => (parts, Some(value)),
        Pending::Number(parts, pending) => {
            let step = pin!(jillclimb_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(Collected::Step(parts.number(step)));
            };
            (parts, Some(value))
        }
        Pending::Text(parts, pending) => {
            let step = pin!(jillclimb_text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(Collected::Step(parts.text(step)));
            };
            (parts, Some(value))
        }
    };
    pin!(parts.collect(host, budget, heap, args, registers, received)).await
}

async fn subject<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    step: CallStep<jillclimb_text_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Run(step.map_resume(Pending::Subject)));
    };
    let Some(text) = Text::new(value)? else {
        return Ok(TYPE);
    };
    text.units(heap.strings()?)?;
    pin!(Output::Concat(value).arguments(host, budget, heap, args)).await
}

async fn literals<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(mut object) = Receiver::new(value) else {
        return Ok(TYPE);
    };
    let got = pin!(jillclimb_array_length::of(host, budget, heap, &mut object)).await?;
    pin!(length(host, budget, heap, args, object, got)).await
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    object: Receiver,
    got: jillclimb_array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let count = match got {
        jillclimb_array_length::Step::Length(length) => length.get(),
        jillclimb_array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|pending| Pending::Length(object, pending)),
            ));
        }
    };
    let substitutions = args.len().min(count).saturating_sub(1);
    let output = Output::Raw {
        object,
        substitutions,
    };
    if count == 0 {
        return pin!(output.finish(host, budget, heap, &[]))
            .await
            .map(|result| Step::Run(CallStep::Complete(result)));
    }
    let slots = count.checked_add(substitutions).ok_or(Fault::Overflow)?;
    Ok(Parts::prepare(output, slots))
}
