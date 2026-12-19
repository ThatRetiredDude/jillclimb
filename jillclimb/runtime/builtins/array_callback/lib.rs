//! Array iteration, reductions, and mapping. All guest calls use VM frames.
#![no_std]

use core::pin::pin;

use jillclimb_array_visit::{Holes, Indices, Visit};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_coerce::to_boolean;
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_intrinsic::ArrayMethod;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault};
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

pub type Step = CallStep<Resume>;

/// Keep the receiver and any partially collected result on their issuing heap.
#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

#[derive(Clone, Copy, Debug)]
enum Next {
    Length(Start, jillclimb_array_length::Resume),
    Species(Items, Transform, jillclimb_array_species::Resume),
    Element(Iteration, Length, jillclimb_array_read::Resume),
    Callback(Iteration, Length, Value),
    Write(Iteration, jillclimb_array_write::Resume),
}

#[derive(Clone, Copy, Debug)]
struct Start {
    object: ObjectId,
    callback: Value,
    argument: Option<Value>,
    method: Method<Transform>,
    reverse: bool,
}

impl Start {
    fn length<H>(
        self,
        heap: &Heap<H>,
        step: jillclimb_array_length::Step,
    ) -> Result<Work, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            jillclimb_array_length::Step::Length(length) => length,
            jillclimb_array_length::Step::Invoke(step) => {
                return Ok(Work::Yield(
                    step.map_resume(|next| Next::Length(self, next)),
                ));
            }
        };
        let Value::Object(callback) = self.callback else {
            return Ok(Work::Yield(CallStep::Complete(TYPE_ERROR)));
        };
        if !heap.kind(callback)?.is_callable() {
            return Ok(Work::Yield(CallStep::Complete(TYPE_ERROR)));
        }
        let items = Items {
            indices: Indices::new(self.object, length, self.reverse),
            callback,
            argument: self.argument,
        };
        Ok(match self.method {
            Method::Visit(visit) => Work::Scan(Iteration {
                items,
                method: Method::Visit(visit),
            }),
            Method::Collect(kind) => Work::Species(items, kind),
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Iteration {
    items: Items,
    method: Method<Output>,
}

impl Iteration {
    fn element(mut self, index: Length, step: jillclimb_array_read::Step) -> Work {
        let value = match step {
            jillclimb_array_read::Step::Absent => return Work::Scan(self),
            jillclimb_array_read::Step::Value(value) => value,
            jillclimb_array_read::Step::Invoke(step) => {
                return Work::Yield(step.map_resume(|next| Next::Element(self, index, next)));
            }
        };
        let visit = match self.method {
            Method::Visit(visit) => visit,
            Method::Collect(_) => Visit::ForEach,
        };
        let Some((receiver, args)) = visit.arguments(
            self.items.indices.object(),
            index,
            value,
            &mut self.items.argument,
        ) else {
            return Work::Scan(self);
        };
        Work::Yield(CallStep::Call {
            callee: self.items.callback,
            receiver,
            args,
            resume: Next::Callback(self, index, value),
        })
    }

    fn returned<H>(
        mut self,
        heap: &Heap<H>,
        index: Length,
        element: Value,
        result: Value,
    ) -> Result<Work, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let visit = match &mut self.method {
            Method::Visit(visit) => *visit,
            Method::Collect(output) => match output.kind {
                Transform::Map => {
                    output.next = index.get();
                    return Ok(Work::Write(self, result));
                }
                Transform::Filter => {
                    return Ok(if to_boolean(heap, result)? {
                        Work::Write(self, element)
                    } else {
                        Work::Scan(self)
                    });
                }
            },
        };
        let value = visit.returned(heap, index, element, result, &mut self.items.argument)?;
        Ok(if let Some(value) = value {
            Work::Yield(CallStep::Complete(BuiltinStep::Return(value)))
        } else {
            Work::Scan(self)
        })
    }

    const fn finish(self) -> Step {
        let value = match self.method {
            Method::Collect(output) => Value::Object(output.object),
            Method::Visit(visit) => return Step::Complete(visit.finish(self.items.argument)),
        };
        Step::Complete(BuiltinStep::Return(value))
    }
}

#[derive(Clone, Copy, Debug)]
struct Items {
    indices: Indices,
    callback: ObjectId,
    argument: Option<Value>,
}

impl Items {
    fn species<E>(
        self,
        kind: Transform,
        step: CallStep<jillclimb_array_species::Resume>,
    ) -> Result<Work, Fault<E>> {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Work::Yield(
                step.map_resume(|next| Next::Species(self, kind, next)),
            ));
        };
        let Value::Object(object) = value else {
            return Err(Fault::InvalidState);
        };
        let method = Method::Collect(Output {
            kind,
            object,
            next: 0,
        });
        Ok(Work::Scan(Iteration {
            items: self,
            method,
        }))
    }
}

#[derive(Clone, Copy, Debug)]
enum Method<T> {
    Visit(Visit),
    Collect(T),
}

impl Method<Transform> {
    const fn from_array(method: ArrayMethod) -> Option<Self> {
        if let ArrayMethod::ForEach = method {
            Some(Self::Visit(Visit::ForEach))
        } else if let ArrayMethod::Some = method {
            Some(Self::Visit(Visit::Some))
        } else if let ArrayMethod::Every = method {
            Some(Self::Visit(Visit::Every))
        } else if matches!(method, ArrayMethod::Find | ArrayMethod::FindLast) {
            Some(Self::Visit(Visit::Find))
        } else if matches!(method, ArrayMethod::FindIndex | ArrayMethod::FindLastIndex) {
            Some(Self::Visit(Visit::FindIndex))
        } else if matches!(method, ArrayMethod::Reduce | ArrayMethod::ReduceRight) {
            Some(Self::Visit(Visit::Reduce))
        } else if let ArrayMethod::Map = method {
            Some(Self::Collect(Transform::Map))
        } else if let ArrayMethod::Filter = method {
            Some(Self::Collect(Transform::Filter))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Transform {
    Map,
    Filter,
}

#[derive(Clone, Copy, Debug)]
struct Output {
    kind: Transform,
    object: ObjectId,
    next: usize,
}

enum Work {
    Yield(CallStep<Next>),
    Species(Items, Transform),
    Scan(Iteration),
    Write(Iteration, Value),
}

impl Work {
    async fn run<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut holes = Holes::default();
        loop {
            budget.charge_fuel(host, 1).await?;
            self = match self {
                Self::Yield(step) => return suspend(heap, step),
                Self::Species(items, kind) => {
                    let length = if matches!(kind, Transform::Map) {
                        items.indices.remaining()
                    } else {
                        0
                    };
                    let step = pin!(jillclimb_array_species::begin(
                        host,
                        budget,
                        heap,
                        items.indices.object(),
                        length
                    ))
                    .await?;
                    items.species(kind, step)?
                }
                Self::Scan(mut iteration) => {
                    let Some(index) = iteration.items.indices.advance()? else {
                        return Ok(iteration.finish());
                    };
                    let object = iteration.items.indices.object();
                    // FindViaPredicate reads each position, including
                    // missing ones, without consulting HasProperty.
                    let mode = match iteration.method {
                        Method::Visit(Visit::Find | Visit::FindIndex) => {
                            jillclimb_array_read::Mode::Dense
                        }
                        Method::Visit(
                            Visit::ForEach | Visit::Some | Visit::Every | Visit::Reduce,
                        )
                        | Method::Collect(_) => jillclimb_array_read::Mode::Sparse,
                    };
                    let step = pin!(jillclimb_array_read::begin(
                        host,
                        budget,
                        heap,
                        object,
                        index.get(),
                        mode
                    ))
                    .await?;
                    if matches!(step, jillclimb_array_read::Step::Absent) {
                        iteration
                            .items
                            .indices
                            .skip_holes(host, budget, heap, &mut holes)?;
                    } else {
                        holes = Holes::default();
                    }
                    iteration.element(index, step)
                }
                Self::Write(mut iteration, value) => {
                    let Method::Collect(output) = &mut iteration.method else {
                        return Err(Fault::InvalidState);
                    };
                    if output.next >= Length::MAX.get() {
                        return Ok(Step::Complete(TYPE_ERROR));
                    }
                    let step = pin!(jillclimb_array_write::begin(
                        host,
                        budget,
                        heap,
                        output.object,
                        output.next,
                        jillclimb_array_write::Action::Define(value)
                    ))
                    .await?;
                    output.next = output.next.checked_add(1).ok_or(Fault::Overflow)?;
                    if let Some(step) = step {
                        return suspend(heap, step.map_resume(|next| Next::Write(iteration, next)));
                    }
                    Self::Scan(iteration)
                }
            }
        }
    }
}

pub const fn handles(method: ArrayMethod) -> bool {
    Method::from_array(method).is_some()
}

/// Read length before reporting a non-callable argument, even on an
/// empty receiver. Preserve omitted initial values across length getters.
pub async fn call<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: ArrayMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let reverse = matches!(
        method,
        ArrayMethod::FindLast | ArrayMethod::FindLastIndex | ArrayMethod::ReduceRight
    );
    let method = Method::from_array(method).ok_or(Fault::Unsupported)?;
    if call.new_target.is_some() {
        return Ok(Step::Complete(TYPE_ERROR));
    }
    let callback = call.arg(0);
    let argument = call.args.get(1).copied();
    heap.check_value(callback)?;
    if let Some(value) = argument {
        heap.check_value(value)?;
    }
    let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(Step::Complete(TYPE_ERROR));
    };
    let start = Start {
        object,
        callback,
        argument,
        method,
        reverse,
    };
    let step = pin!(jillclimb_array_length::begin(host, budget, heap, object)).await?;
    pin!(start.length(heap, step)?.run(host, budget, heap)).await
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = resume.0.enter(heap)?;
    budget.charge_fuel(host, 1).await?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let work = match next {
        Next::Length(start, next) => {
            let step = pin!(jillclimb_array_length::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            start.length(heap, step)?
        }
        Next::Species(items, kind, next) => {
            let step = pin!(jillclimb_array_species::resume(
                host,
                budget,
                heap,
                next,
                Ok(value)
            ))
            .await?;
            items.species(kind, step)?
        }
        Next::Element(iteration, index, next) => {
            let step = pin!(next.resume(host, budget, heap, value)).await?;
            iteration.element(index, step)
        }
        Next::Callback(iteration, index, element) => {
            iteration.returned(heap, index, element, value)?
        }
        Next::Write(iteration, next) => {
            if !next.accepted(value)? {
                return Ok(Step::Complete(TYPE_ERROR));
            }
            Work::Scan(iteration)
        }
    };
    pin!(work.run(host, budget, heap)).await
}

fn suspend<H>(heap: &mut Heap<H>, step: CallStep<Next>) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    let next = match step {
        CallStep::Complete(result) => return Ok(Step::Complete(result)),
        CallStep::Call { resume, .. } | CallStep::Forward { resume, .. } => resume,
    };
    let pending = heap.suspend_getter(next)?;
    Ok(step.map_resume(|_| Resume(pending)))
}
