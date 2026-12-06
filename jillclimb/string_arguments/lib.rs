//! Convert variadic String operands in order. Only completed primitives
//! enter the VM's register window, which expires with the guest frame.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use coerce::{Text, to_number, to_string};
use heap::{Heap, HeapHost};
use intrinsic::StringMethod;
use policy::{Budget, Fault, Resource};
use primitive::Hint;
use string_builtin::Codes;
use to_object::to_object;
use value::{ObjectId, StringId, Value};

const TYPE: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
const RANGE: Step = Step::Run(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
type Step = WorkStep<Resume>;

/// No borrowed heap data or partially joined string survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Pending);

#[derive(Clone, Copy, Debug)]
enum Pending {
    Subject(text_primitive::Resume),
    Raw,
    Length(ObjectId, array_length::Resume),
    Prepare(Parts),
    Element(Parts),
    Number(Parts, primitive::Resume),
    Text(Parts, text_primitive::Resume),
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
            resume: Resume(Pending::Prepare(parts)),
        }
    }

    fn operand<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        call: Call<'_>,
    ) -> Result<Get, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let index = if let Output::Raw {
            object,
            substitutions,
        } = self.output
        {
            // Alternate literals and available substitutions. Once all
            // substitutions are used, every remaining slot is a literal.
            let pair = self.next >> 1;
            if pair < substitutions && !self.next.is_multiple_of(2) {
                pair.checked_add(1).ok_or(Fault::Overflow)?
            } else {
                let index = self
                    .next
                    .checked_sub(pair.min(substitutions))
                    .ok_or(Fault::InvalidState)?;
                let mut digits = [0; 20];
                let name = heap::index_units(index, &mut digits).ok_or(Fault::Overflow)?;
                return access::named(host, budget, heap, object, name);
            }
        } else {
            self.next
        };
        let value = *call.args.get(index).ok_or(Fault::InvalidState)?;
        Ok(Get::Value(value))
    }

    fn number(self, step: CallStep<primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|pending| Resume(Pending::Number(self, pending))))
    }

    fn text(self, step: CallStep<text_primitive::Resume>) -> Step {
        Step::Run(step.map_resume(|pending| Resume(Pending::Text(self, pending))))
    }

    async fn collect<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
        registers: &mut [Value],
        mut received: Option<Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if registers.len() != self.count {
            return Err(Fault::Capacity);
        }
        while self.next < self.count {
            budget.charge(host, Resource::Fuel, 1)?;
            let mut value = if let Some(value) = received.take() {
                value
            } else {
                match self.operand(host, budget, heap, call)? {
                    Get::Value(value) => value,
                    Get::Getter(callee) => {
                        let Output::Raw { object, .. } = self.output else {
                            return Err(Fault::InvalidState);
                        };
                        return Ok(Step::Run(CallStep::Call {
                            callee,
                            receiver: Value::Object(object),
                            args: Arguments::None,
                            resume: Resume(Pending::Element(self)),
                        }));
                    }
                }
            };
            // Detect every abrupt conversion before reading the next
            // operand. A primitive's spelling cannot change during a call.
            if let Output::Codes(codes) = self.output {
                if matches!(value, Value::Object(_)) {
                    let step =
                        pin!(primitive::begin(host, budget, heap, value, Hint::Number)).await?;
                    let CallStep::Complete(BuiltinStep::Return(number)) = step else {
                        return Ok(self.number(step));
                    };
                    value = number;
                }
                let Some(number) = to_number(host, budget, heap, value)? else {
                    return Ok(TYPE);
                };
                if codes.point(number).is_none() {
                    return Ok(RANGE);
                }
                value = Value::Number(number);
            } else {
                if matches!(value, Value::Object(_) | Value::BigInt(_)) {
                    let step = pin!(text_primitive::begin(host, budget, heap, value)).await?;
                    let CallStep::Complete(BuiltinStep::Return(text)) = step else {
                        return Ok(self.text(step));
                    };
                    value = text;
                }
                if Text::new(value)?.is_none() {
                    return Ok(TYPE);
                }
            }
            *registers.get_mut(self.next).ok_or(Fault::Capacity)? = value;
            self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        }
        pin!(self.output.finish(host, budget, heap, registers)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Output {
    Codes(Codes),
    Concat(StringId),
    Raw {
        object: ObjectId,
        substitutions: usize,
    },
}

impl Output {
    async fn arguments<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        call: Call<'_>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        for &arg in call.args {
            budget.charge(host, Resource::Fuel, 1)?;
            if matches!(arg, Value::Object(_))
                || (matches!(self, Self::Concat(_)) && matches!(arg, Value::BigInt(_)))
            {
                return Ok(Parts::prepare(self, call.args.len()));
            }
        }
        pin!(self.finish(host, budget, heap, call.args)).await
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        mut args: &[Value],
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (method, receiver) = match self {
            Self::Codes(Codes::Units) => (StringMethod::FromCharCode, Value::Undefined),
            Self::Codes(Codes::Points) => (StringMethod::FromCodePoint, Value::Undefined),
            Self::Concat(subject) => (StringMethod::Concat, Value::String(subject)),
            Self::Raw { .. } => {
                if let Some((&first, rest)) = args.split_first() {
                    let Some(id) = pin!(to_string(host, budget, heap, first)).await? else {
                        return Ok(TYPE);
                    };
                    args = rest;
                    (StringMethod::Concat, Value::String(id))
                } else {
                    (StringMethod::Constructor, Value::Undefined)
                }
            }
        };
        let call = Call {
            receiver,
            args,
            new_target: None,
        };
        let result = pin!(string_builtin::call(host, budget, heap, method, call)).await?;
        Ok(Step::Run(CallStep::Complete(result)))
    }
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: StringMethod,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    if method == StringMethod::Concat {
        if matches!(call.receiver, Value::Undefined | Value::Null) {
            return Ok(TYPE);
        }
        let step = pin!(text_primitive::begin(host, budget, heap, call.receiver)).await?;
        return pin!(subject(host, budget, heap, call, step)).await;
    }
    if method == StringMethod::Raw {
        let template = call.arg(0);
        let Some(got) = pin!(access::named_v(
            host,
            budget,
            heap,
            template,
            &b"raw".map(u16::from)
        ))
        .await?
        else {
            return Ok(TYPE);
        };
        return match got {
            Get::Value(value) => pin!(literals(host, budget, heap, call, value)).await,
            Get::Getter(callee) => {
                let object = pin!(to_object(host, budget, heap, template))
                    .await?
                    .ok_or(Fault::InvalidState)?;
                Ok(Step::Run(CallStep::Call {
                    callee,
                    receiver: Value::Object(object),
                    args: Arguments::None,
                    resume: Resume(Pending::Raw),
                }))
            }
        };
    }
    let codes = if method == StringMethod::FromCharCode {
        Codes::Units
    } else if method == StringMethod::FromCodePoint {
        Codes::Points
    } else {
        return Err(Fault::InvalidState);
    };
    pin!(Output::Codes(codes).arguments(host, budget, heap, call)).await
}

pub async fn resume<H>(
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
    budget.charge(host, Resource::Fuel, 1)?;
    if matches!(resume.0, Pending::Prepare(_)) && !matches!(result, Ok(Value::Undefined)) {
        return Err(Fault::InvalidState);
    }
    let value = match result {
        Ok(value) => value,
        Err(value) => {
            heap.check_value(value)?;
            return Ok(Step::Run(CallStep::Complete(BuiltinStep::Throw(value))));
        }
    };
    heap.check_value(value)?;
    let (parts, received) = match resume.0 {
        Pending::Raw => return pin!(literals(host, budget, heap, call, value)).await,
        Pending::Length(object, pending) => {
            let got = pin!(array_length::resume(host, budget, heap, pending, Ok(value))).await?;
            return pin!(length(host, budget, heap, call, object, got)).await;
        }
        Pending::Subject(pending) => {
            let step = pin!(text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            return pin!(subject(host, budget, heap, call, step)).await;
        }
        Pending::Prepare(parts) => (parts, None),
        Pending::Element(parts) => (parts, Some(value)),
        Pending::Number(parts, pending) => {
            let step = pin!(primitive::resume(host, budget, heap, pending, Ok(value))).await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(parts.number(step));
            };
            (parts, Some(value))
        }
        Pending::Text(parts, pending) => {
            let step = pin!(text_primitive::resume(
                host,
                budget,
                heap,
                pending,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(parts.text(step));
            };
            (parts, Some(value))
        }
    };
    pin!(parts.collect(host, budget, heap, call, registers, received)).await
}

async fn subject<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    step: CallStep<text_primitive::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(Step::Run(
            step.map_resume(|pending| Resume(Pending::Subject(pending))),
        ));
    };
    let Some(id) = pin!(to_string(host, budget, heap, value)).await? else {
        return Ok(TYPE);
    };
    pin!(Output::Concat(id).arguments(host, budget, heap, call)).await
}

async fn literals<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Some(object) = pin!(to_object(host, budget, heap, value)).await? else {
        return Ok(TYPE);
    };
    let got = pin!(array_length::begin(host, budget, heap, object)).await?;
    pin!(length(host, budget, heap, call, object, got)).await
}

async fn length<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
    object: ObjectId,
    got: array_length::Step,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let count = match got {
        array_length::Step::Length(length) => length.get(),
        array_length::Step::Invoke(step) => {
            return Ok(Step::Run(
                step.map_resume(|pending| Resume(Pending::Length(object, pending))),
            ));
        }
    };
    let substitutions = call.args.len().min(count).saturating_sub(1);
    let output = Output::Raw {
        object,
        substitutions,
    };
    if count == 0 {
        return pin!(output.finish(host, budget, heap, &[])).await;
    }
    let slots = count.checked_add(substitutions).ok_or(Fault::Overflow)?;
    Ok(Parts::prepare(output, slots))
}
