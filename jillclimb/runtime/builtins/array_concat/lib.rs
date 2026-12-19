//! Array.prototype.concat. Determine spreadability and length separately
//! for each item, after any observable work on the previous item.
#![no_std]

use core::pin::pin;

use jillclimb_array_copy::{Mode, Range};
use jillclimb_array_write::Action;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::WellKnownSymbol;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

type Step = CallStep<Phase>;

#[derive(Clone, Copy, Debug)]
pub struct Resume(jillclimb_array_like::Arguments, Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Species(ObjectId, jillclimb_array_species::Resume),
    Spread(Target, ObjectId),
    Length(Target, ObjectId, jillclimb_array_length::Resume),
    Copy(Target, jillclimb_array_copy::Resume),
    Append(Target, jillclimb_array_write::Resume),
    Setter(ObjectId, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Target {
    object: ObjectId,
    index: usize,
    argument: usize,
}

impl Target {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        args: &[Value],
        mut item: Item,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        loop {
            budget.charge_fuel(host, 1).await?;
            item = match item {
                Item::Next => {
                    let Some(&value) = args.get(self.argument) else {
                        break;
                    };
                    self.argument = self.argument.checked_add(1).ok_or(Fault::Overflow)?;
                    Item::Check(value)
                }
                Item::Check(Value::Object(source)) => {
                    let step = flag(host, budget, heap, source)?;
                    let CallStep::Complete(BuiltinStep::Return(flag)) = step else {
                        return Ok(step.map_resume(|()| Phase::Spread(self, source)));
                    };
                    Item::Spread(source, flag)
                }
                Item::Check(value) => Item::Append(value),
                Item::Spread(source, flag) => {
                    let spread = if matches!(flag, Value::Undefined) {
                        let Some(spread) = jillclimb_array_like::is_array(
                            host,
                            budget,
                            heap,
                            Value::Object(source),
                        )?
                        else {
                            return Ok(TYPE_ERROR);
                        };
                        spread
                    } else {
                        jillclimb_coerce::to_boolean(heap, flag)?
                    };
                    if spread {
                        let length =
                            pin!(jillclimb_array_length::begin(host, budget, heap, source)).await?;
                        Item::Length(source, length)
                    } else {
                        Item::Append(Value::Object(source))
                    }
                }
                Item::Length(source, length) => {
                    let count = match length {
                        jillclimb_array_length::Step::Length(length) => length.get(),
                        jillclimb_array_length::Step::Invoke(step) => {
                            return Ok(step.map_resume(|r| Phase::Length(self, source, r)));
                        }
                    };
                    let to = self.index;
                    self.index = to.checked_add(count).ok_or(Fault::Overflow)?;
                    if self.index > Length::MAX.get() {
                        return Ok(TYPE_ERROR);
                    }
                    let range = Range {
                        source,
                        target: self.object,
                        from: 0,
                        to,
                        count,
                        mode: Mode::Sparse,
                    };
                    if let Some(step) = pin!(range.begin(host, budget, heap)).await? {
                        return Ok(step.map_resume(|r| Phase::Copy(self, r)));
                    }
                    Item::Next
                }
                Item::Append(value) => {
                    if self.index >= Length::MAX.get() {
                        return Ok(TYPE_ERROR);
                    }
                    let write = pin!(jillclimb_array_write::begin(
                        host,
                        budget,
                        heap,
                        self.object,
                        self.index,
                        Action::Define(value)
                    ))
                    .await?;
                    self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
                    if let Some(step) = write {
                        return Ok(step.map_resume(|r| Phase::Append(self, r)));
                    }
                    Item::Next
                }
            }
        }
        let length = Length::new(self.index).ok_or(Fault::InvalidState)?;
        let write = pin!(jillclimb_array_write::length(
            host,
            budget,
            heap,
            self.object,
            length
        ))
        .await?;
        if let Some(step) = write {
            return Ok(step.map_resume(|r| Phase::Setter(self.object, r)));
        }
        Ok(Step::Complete(BuiltinStep::Return(Value::Object(
            self.object,
        ))))
    }
}

enum Item {
    Next,
    Check(Value),
    Spread(ObjectId, Value),
    Length(ObjectId, jillclimb_array_length::Step),
    Append(Value),
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.check_payer(budget)?;
    let step = pin!(start(host, budget, heap, call)).await?;
    step.try_map_resume(|next| {
        let frame = jillclimb_array_like::Arguments::capture(heap, call.args)?;
        Ok(Resume(frame, next))
    })
}

async fn start<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let Value::Object(first) = call.receiver else {
        if matches!(call.receiver, Value::Null | Value::Undefined) {
            return Ok(TYPE_ERROR);
        }
        return pin!(primitive(host, budget, heap, call)).await;
    };
    let step = pin!(jillclimb_array_species::begin(host, budget, heap, first, 0)).await?;
    pin!(constructed(host, budget, heap, first, call.args, step)).await
}

fn flag<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    source: ObjectId,
) -> Result<CallStep<()>, Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::IsConcatSpreadable)?);
    jillclimb_proxy_trap::read_key(host, budget, heap, source, key, Value::Object(source))
}

/// The receiver, unlike primitive arguments, is boxed. Until a getter
/// sees the wrapper, publish it together with the fresh result and
/// its first property when the wrapper is not spread.
async fn primitive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    // Two objects, one property and the one-digit index name.
    pin!(heap.reserve(host, budget, 4, 1)).await?;
    let mut batch = heap.batch();
    let (source, object) =
        jillclimb_array_species::boxed_in(host, budget, &mut batch, call.receiver, 0)?;
    let mut target = Target {
        object,
        index: 0,
        argument: 0,
    };
    let step = flag(host, budget, &batch, source)?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        if !matches!(step, CallStep::Complete(_)) {
            budget.check(host)?;
            batch.commit();
        }
        return Ok(step.map_resume(|()| Phase::Spread(target, source)));
    };
    let item = if jillclimb_coerce::to_boolean(&batch, value)? {
        Item::Spread(source, value)
    } else {
        jillclimb_array_like::create_index(
            host,
            budget,
            &mut batch,
            object,
            jillclimb_array_like::ArrayIndex::ZERO,
            Value::Object(source),
        )?;
        target.index = 1;
        Item::Next
    };
    budget.check(host)?;
    batch.commit();
    if target.index == 1 && call.args.is_empty() {
        return Ok(Step::Complete(BuiltinStep::Return(Value::Object(object))));
    }
    pin!(target.run(host, budget, heap, call.args, item)).await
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
    let Resume(frame, phase) = resume;
    let (items, value) = match frame.reply(host, budget, heap, args, result).await? {
        Ok(reply) => reply,
        Err(reason) => return Ok(CallStep::Complete(BuiltinStep::Throw(reason))),
    };
    let step = pin!(advance(host, budget, heap, phase, items, value)).await?;
    Ok(step.map_resume(|next| Resume(frame, next)))
}

async fn advance<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    phase: Phase,
    args: &[Value],
    value: Value,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let (target, item) = match phase {
        Phase::Species(first, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            return pin!(constructed(host, budget, heap, first, args, step)).await;
        }
        Phase::Spread(target, source) => (target, Item::Spread(source, value)),
        Phase::Length(target, source, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            (target, Item::Length(source, step))
        }
        Phase::Copy(target, next) => {
            if let Some(step) = pin!(next.resume(host, budget, heap, value)).await? {
                return Ok(step.map_resume(|r| Phase::Copy(target, r)));
            }
            (target, Item::Next)
        }
        Phase::Append(target, write) => {
            if !write.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            (target, Item::Next)
        }
        Phase::Setter(target, write) => {
            if !write.accepted(value)? {
                return Ok(TYPE_ERROR);
            }
            return Ok(Step::Complete(BuiltinStep::Return(Value::Object(target))));
        }
    };
    pin!(target.run(host, budget, heap, args, item)).await
}

async fn constructed<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    first: ObjectId,
    args: &[Value],
    step: CallStep<jillclimb_array_species::Resume>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let CallStep::Complete(BuiltinStep::Return(result)) = step else {
        return Ok(step.map_resume(|r| Phase::Species(first, r)));
    };
    let Value::Object(object) = result else {
        return Err(Fault::InvalidState);
    };
    let target = Target {
        object,
        index: 0,
        argument: 0,
    };
    pin!(target.run(host, budget, heap, args, Item::Check(Value::Object(first)))).await
}
