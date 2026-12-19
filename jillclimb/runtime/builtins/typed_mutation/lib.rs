//! Resumable arguments and array-like sources of typed array mutations.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{HeapHost, ObjectKind};
use jillclimb_intrinsic::TypedArrayMethod;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_typed_items::{Items, Source};
use jillclimb_typed_write::{Edit, Target, Update};
use jillclimb_value::Value;
use jillclimb_view_access::Views;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Set,
    Fill,
    CopyWithin,
}

impl Method {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        if matches!(method, TypedArrayMethod::Set) {
            Some(Self::Set)
        } else if matches!(method, TypedArrayMethod::Fill) {
            Some(Self::Fill)
        } else if matches!(method, TypedArrayMethod::CopyWithin) {
            Some(Self::CopyWithin)
        } else {
            None
        }
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge_fuel(views.host, 1).await?;
        let Value::Object(object) = call.receiver else {
            return Ok(TYPE);
        };
        if call.new_target.is_some()
            || !matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
        {
            return Ok(TYPE);
        }
        let Some((target, _)) = Target::new(views, object)? else {
            return Ok(TYPE);
        };
        let (operand, value) = if matches!(self, Self::Set) {
            // On mutable storage offset conversion precedes bounds checks.
            (Operand::Offset(call.arg(0)), call.arg(1))
        } else {
            let Some(length) = views.length(object)? else {
                return Ok(TYPE);
            };
            let bounds = Bounds {
                length,
                start: call.arg(1),
                end: call.arg(2),
            };
            let operand = if matches!(self, Self::Fill) {
                Operand::Value(bounds)
            } else {
                Operand::Target(bounds)
            };
            (operand, call.arg(0))
        };
        let step = pin!(jillclimb_primitive::begin(
            views.host,
            views.budget,
            views.heap,
            value,
            Hint::Number
        ))
        .await?;
        pin!(operand.advance(views, target, step)).await
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self.0 {
            Phase::Operand(target, operand, next) => {
                target.id(views)?;
                let step = pin!(jillclimb_primitive::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    result
                ))
                .await?;
                pin!(operand.advance(views, target, step)).await
            }
            Phase::Length(copy, next) => {
                copy.target.id(views)?;
                let step = pin!(jillclimb_array_length::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    result
                ))
                .await?;
                pin!(copy.length(views, step)).await
            }
            Phase::Items(next) => {
                let step = pin!(next.resume(views, &[], result)).await?;
                Ok(ArrayLike::copied(step))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Operand(Target, Operand, jillclimb_primitive::Resume),
    Length(ArrayLike, jillclimb_array_length::Resume),
    Items(jillclimb_typed_items::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Operand {
    Offset(Value),
    Value(Bounds),
    Target(Bounds),
    Start(Length, Edit, Value),
    End(Length, Edit, usize),
}

impl Operand {
    async fn advance<H>(
        mut self,
        views: &mut Views<'_, H>,
        target: Target,
        mut step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|next| Resume(Phase::Operand(target, self, next))));
            };
            let outcome = match self.accept(views, target, value) {
                Ok(Action::Convert(next, value)) => {
                    self = next;
                    step = pin!(jillclimb_primitive::begin(
                        views.host,
                        views.budget,
                        views.heap,
                        value,
                        Hint::Number
                    ))
                    .await?;
                    continue;
                }
                Ok(Action::Like(mut copy)) => {
                    let step = pin!(jillclimb_array_length::of(
                        views.host,
                        views.budget,
                        views.heap,
                        &mut copy.source
                    ))
                    .await?;
                    return pin!(copy.length(views, step)).await;
                }
                Ok(Action::Update(update)) => pin!(update.finish(views)).await,
                Err(error) => Err(error),
            };
            return Ok(CallStep::Complete(match outcome {
                Ok(value) => BuiltinStep::Return(value),
                Err(error) => error.completion()?,
            }));
        }
    }

    fn accept<H>(
        self,
        views: &mut Views<'_, H>,
        target: Target,
        value: Value,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self {
            Self::Offset(source) => {
                let offset = views.inputs().integer(value)?;
                let offset =
                    usize::try_from(offset).map_err(|_| Failure::Guest(ErrorKind::Range))?;
                if let Value::Object(object) = source
                    && matches!(views.heap.kind(object)?, ObjectKind::TypedArray { .. })
                {
                    let update = Update::Set(target, offset, object);
                    return Ok(Action::Update(update));
                }
                let length = views
                    .length(target.id(views)?)?
                    .ok_or(Failure::Guest(ErrorKind::Type))?;
                let source = Receiver::new(source).ok_or(Failure::Guest(ErrorKind::Type))?;
                Ok(Action::Like(ArrayLike {
                    target,
                    offset,
                    length,
                    source,
                }))
            }
            Self::Value(bounds) => {
                let element = views.indexed(target.id(views)?)?.view.element();
                let numeric = views.numeric(element, value)?;
                Ok(bounds.start(Edit::Fill(numeric)))
            }
            Self::Target(bounds) => {
                let index = bounds.length.clamped_index(views.inputs().integer(value)?);
                Ok(bounds.start(Edit::CopyTo(index)))
            }
            Self::Start(length, edit, end) => {
                let first = length.clamped_index(views.inputs().integer(value)?);
                let end = if matches!(end, Value::Undefined) {
                    Value::Number(length.number())
                } else {
                    end
                };
                Ok(Action::Convert(Self::End(length, edit, first), end))
            }
            Self::End(length, edit, first) => {
                let end = length.clamped_index(views.inputs().integer(value)?);
                let update = Update::Edit(target, edit, length, first, end);
                Ok(Action::Update(update))
            }
        }
    }
}

/// Pending range arguments use the initial length. Their conversions still
/// observe effects of all earlier guest calls.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    length: Length,
    start: Value,
    end: Value,
}

impl Bounds {
    const fn start(self, edit: Edit) -> Action {
        Action::Convert(Operand::Start(self.length, edit, self.end), self.start)
    }
}

enum Action {
    Convert(Operand, Value),
    Like(ArrayLike),
    Update(Update<'static>),
}

/// Set compares the source length against the target extent captured
/// before the length getter. Individual writes use fresh bounds.
#[derive(Clone, Copy, Debug)]
struct ArrayLike {
    target: Target,
    offset: usize,
    length: Length,
    source: Receiver,
}

impl ArrayLike {
    async fn length<H>(
        self,
        views: &mut Views<'_, H>,
        step: jillclimb_array_length::Step,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let count = match step {
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(step.map_resume(|next| Resume(Phase::Length(self, next))));
            }
            jillclimb_array_length::Step::Length(count) => count,
        };
        if self
            .offset
            .checked_add(count.get())
            .is_none_or(|end| end > self.length.get())
        {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Range)));
        }
        let items = Items::new(
            self.target.id(views)?,
            self.offset,
            count,
            Source::Like(self.source),
        );
        Ok(Self::copied(pin!(items.begin(views, &[], None)).await?))
    }

    fn copied(step: CallStep<jillclimb_typed_items::Resume>) -> CallStep<Resume> {
        if matches!(step, CallStep::Complete(BuiltinStep::Return(_))) {
            CallStep::Complete(BuiltinStep::Return(Value::Undefined))
        } else {
            step.map_resume(|next| Resume(Phase::Items(next)))
        }
    }
}
