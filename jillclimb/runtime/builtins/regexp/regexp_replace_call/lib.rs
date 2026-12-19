//! Resumable execution of `RegExp.prototype[Symbol.replace]`.
#![no_std]

use core::ops::ControlFlow;
use core::pin::pin;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_coerce::Text;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_regexp_exec::RegExpAccess;
use jillclimb_regexp_index::Modes;
use jillclimb_regexp_replace::Plan;
use jillclimb_regexp_steps::Op;
use jillclimb_regexp_substitute::{Replacement, Subject};
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Collect(Replace, Pending),
    Native(jillclimb_regexp_replace_native::Resume),
    Results(PendingGetter<()>, jillclimb_regexp_replace_results::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Pending {
    Read(Field, jillclimb_regexp_steps::Resume),
    Exec(jillclimb_regexp_exec::Resume),
    Prepare(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Replace {
    owner: PendingGetter<()>,
    object: ObjectId,
    input: Value,
    replacement: Value,
    modes: Modes,
    count: usize,
}

impl Replace {
    fn receive<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        field: Field,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        match field {
            Field::Subject => {
                self.input = value;
                if let Value::Object(id) = self.replacement
                    && heap.kind(id)?.is_callable()
                {
                    Ok(Action::Flags)
                } else {
                    Ok(Action::Read(Field::Template, Op::Text(self.replacement)))
                }
            }
            Field::Template => {
                self.replacement = value;
                Ok(Action::Flags)
            }
            Field::Flags => {
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                self.modes = Modes::scan(host, budget, text.units(heap.strings()?)?)?;
                Ok(Action::Match)
            }
            Field::Assigned => Ok(Action::Exec),
            Field::Whole => {
                let text = Text::new(value)?.ok_or(Fault::InvalidState)?;
                if !text.units(heap.strings()?)?.is_empty() {
                    return Ok(Action::Exec);
                }
                let Value::String(input) = self.input else {
                    return Err(Fault::InvalidState);
                };
                Ok(Action::Read(
                    Field::Assigned,
                    Op::Advance {
                        receiver: self.object,
                        input,
                        unicode: self.modes.unicode,
                    },
                ))
            }
        }
    }

    /// A successful native exec or invocation of an override has
    /// already exposed the subject. Reuse its canonical handle.
    fn executed<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        value: Value,
    ) -> Result<Action, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if !matches!(self.input, Value::String(_)) {
            let text = Text::new(self.input)?.ok_or(Fault::InvalidState)?;
            if let Some(id) = heap.find(host, budget, text.units(heap.strings()?)?)? {
                self.input = Value::String(id);
            } else if matches!(value, Value::Object(_)) {
                return Err(Fault::InvalidState);
            }
        }
        if let Value::Object(id) = value {
            Ok(Action::Collect(id))
        } else if matches!(value, Value::Null) {
            Ok(Action::End)
        } else {
            Err(Fault::InvalidState)
        }
    }

    fn collect<E>(&mut self, registers: &mut [Value], id: ObjectId) -> Result<Action, Fault<E>> {
        let count = self.count.checked_add(1).ok_or(Fault::Overflow)?;
        if registers.len() != count {
            return Err(Fault::Capacity);
        }
        *registers.get_mut(self.count).ok_or(Fault::Capacity)? = Value::Object(id);
        self.count = count;
        Ok(if self.modes.global {
            Action::Read(Field::Whole, Op::WholeText(id))
        } else {
            Action::End
        })
    }

    async fn finish<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.count == 0 {
            let input = pin!(jillclimb_coerce::to_string(host, budget, heap, self.input))
                .await?
                .ok_or(Fault::InvalidState)?;
            return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                Value::String(input),
            ))));
        }
        let Value::String(input) = self.input else {
            return Err(Fault::InvalidState);
        };
        let replacement = if let Value::Object(id) = self.replacement {
            Replacement::Function(id)
        } else {
            Replacement::Template(self.replacement)
        };
        let subject = Subject { input, replacement };
        let owner = self.owner;
        let step = jillclimb_regexp_replace_results::begin(subject, self.count)?;
        Ok(step.map_resume(|next| Resume(After::Results(owner, next))))
    }

    fn pending(self, step: CallStep<jillclimb_regexp_exec::Resume>) -> WorkStep<Resume> {
        WorkStep::Run(step.map_resume(|next| Resume(After::Collect(self, Pending::Exec(next)))))
    }

    fn waiting(
        self,
        field: Field,
        step: CallStep<jillclimb_regexp_steps::Resume>,
    ) -> WorkStep<Resume> {
        WorkStep::Run(
            step.map_resume(|next| Resume(After::Collect(self, Pending::Read(field, next)))),
        )
    }
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Subject,
    Template,
    Flags,
    Assigned,
    Whole,
}

enum Action {
    Read(Field, Op),
    Flags,
    Match,
    Exec,
    Collect(ObjectId),
    End,
}
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    call: Call<'_>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(object) = call.receiver else {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    };
    if call.new_target.is_some() {
        return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR)));
    }
    let replacement = call.arg(1);
    let input = call.arg(0);
    let current = Replace {
        owner: heap.suspend_getter(())?,
        object,
        input,
        replacement,
        modes: Modes::default(),
        count: 0,
    };
    let action = Action::Read(Field::Subject, Op::Text(input));
    pin!(drive(host, budget, heap, current, action)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    // Numeric handles in the saved state and in the returned result
    // are meaningful only on the heap that started this operation.
    match &resume.0 {
        After::Collect(current, _) => current.owner.enter(heap)?,
        After::Native(next) => next.check_heap(heap)?,
        After::Results(owner, _) => owner.enter(heap)?,
    }
    budget.charge_fuel(host, 1).await?;
    let (Ok(value) | Err(value)) = result;
    heap.check_value(value)?;
    if result.is_err() {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(value))));
    }
    // Do not reserve a widened result for each inactive handler while
    // collection polls observable property reads on the native stack.
    let mut output = Err(Fault::InvalidState);
    match resume.0 {
        After::Native(next) => {
            pin!(jillclimb_call::map_into(
                pin!(jillclimb_regexp_replace_native::resume(
                    host, budget, heap, registers, next, result
                )),
                |step| step.map_resume(|next| Resume(After::Native(next))),
                &mut output,
            ))
            .await;
            output
        }
        After::Results(owner, next) => {
            pin!(jillclimb_call::map_into(
                pin!(jillclimb_regexp_replace_results::resume(
                    host, budget, heap, registers, next, result
                )),
                |step| step.map_resume(|next| Resume(After::Results(owner, next))),
                &mut output,
            ))
            .await;
            output
        }
        After::Collect(mut current, pending) => {
            // Finish the pending step before driving any more guest coercions.
            // Keeping both futures live would overlap their native stacks.
            let action = match pin!(resume_collection(
                host,
                budget,
                heap,
                registers,
                &mut current,
                pending,
                value
            ))
            .await?
            {
                ControlFlow::Break(step) => return Ok(step),
                ControlFlow::Continue(action) => action,
            };
            pin!(drive(host, budget, heap, current, action)).await
        }
    }
}

async fn resume_collection<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    registers: &mut [Value],
    current: &mut Replace,
    pending: Pending,
    value: Value,
) -> Result<ControlFlow<WorkStep<Resume>, Action>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let action = match pending {
        Pending::Prepare(id) => {
            if !matches!(value, Value::Undefined) {
                return Err(Fault::InvalidState);
            }
            current.collect(registers, id)?
        }
        Pending::Read(field, next) => {
            let step = pin!(jillclimb_regexp_steps::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(ControlFlow::Break(current.waiting(field, step)));
            };
            current.receive(host, budget, heap, field, value)?
        }
        Pending::Exec(next) => {
            let step = pin!(jillclimb_regexp_exec::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(ControlFlow::Break(current.pending(step)));
            };
            current.executed(host, budget, heap, value)?
        }
    };
    Ok(ControlFlow::Continue(action))
}

async fn drive<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    mut current: Replace,
    mut action: Action,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + RegExpAccess<MatchError = <H as Host>::Error>,
{
    let object = current.object;
    loop {
        budget.charge_fuel(host, 1).await?;
        action = match action {
            Action::Read(field, op) => {
                let step = pin!(jillclimb_regexp_steps::begin(host, budget, heap, op)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(current.waiting(field, step));
                };
                current.receive(host, budget, heap, field, value)?
            }
            Action::Flags => match jillclimb_regexp_get::native_flags(host, budget, heap, object) {
                Ok(Some(text)) => {
                    current.modes = Modes::scan(host, budget, text.units()?)?;
                    Action::Match
                }
                Ok(None) => return Ok(WorkStep::Run(CallStep::Complete(TYPE_ERROR))),
                Err(Fault::Unsupported) => Action::Read(Field::Flags, Op::FlagsText(object)),
                Err(error) => return Err(error),
            },
            Action::Match => {
                let plan = pin!(jillclimb_regexp_replace::with_modes(
                    host,
                    budget,
                    heap,
                    object,
                    current.input,
                    current.replacement,
                    current.modes
                ))
                .await?;
                if let Some(plan) = plan {
                    return planned(plan);
                }
                if current.modes.global {
                    Action::Read(Field::Assigned, Op::SetIndex(object, Value::Number(0.0)))
                } else {
                    Action::Exec
                }
            }
            Action::Exec => {
                let step = pin!(jillclimb_regexp_exec::begin_primitive(
                    host,
                    budget,
                    heap,
                    object,
                    current.input
                ))
                .await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(current.pending(step));
                };
                current.executed(host, budget, heap, value)?
            }
            Action::Collect(id) => {
                let slots = current.count.checked_add(1).ok_or(Fault::Overflow)?;
                return Ok(WorkStep::Prepare {
                    slots,
                    resume: Resume(After::Collect(current, Pending::Prepare(id))),
                });
            }
            Action::End => return pin!(current.finish(host, budget, heap)).await,
        };
    }
}

fn planned<E>(plan: Plan) -> Result<WorkStep<Resume>, Fault<E>> {
    match plan {
        Plan::Done(step) => Ok(WorkStep::Run(CallStep::Complete(step))),
        Plan::Matches(sequence) => {
            let step = jillclimb_regexp_replace_native::begin(sequence)?;
            Ok(step.map_resume(|next| Resume(After::Native(next))))
        }
    }
}
