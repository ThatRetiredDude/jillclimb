//! Array iteration, reductions, and mapping. All guest calls use VM frames.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use coerce::to_boolean;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::ArrayMethod;
use length::Length;
use policy::{Budget, Fault, Resource};
use to_object::to_object;
use value::{ObjectId, Value};

const TYPE_ERROR: Step = Step::Complete(BuiltinStep::Error(ErrorKind::Type));

pub type Step = CallStep<Resume>;

/// Only the executing VM can supply a call's guest return or throw.
#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Length(Start, array_length::Resume),
    Species(Items, Transform, array_species::Resume),
    Element(Iteration, Length),
    Callback(Iteration, Length, Value),
    Inner(Iteration, Indices),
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
    fn length<H>(self, heap: &Heap<H>, step: array_length::Step) -> Result<Work, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let length = match step {
            array_length::Step::Length(length) => length,
            array_length::Step::Invoke(step) => {
                return Ok(Work::Yield(
                    step.map_resume(|next| Resume(Next::Length(self, next))),
                ));
            }
        };
        let Value::Object(callback) = self.callback else {
            return Ok(Work::Yield(TYPE_ERROR));
        };
        if !heap.kind(callback)?.is_callable() {
            return Ok(Work::Yield(TYPE_ERROR));
        }
        let items = Items {
            indices: Indices {
                object: self.object,
                start: 0,
                end: length.get(),
                reverse: self.reverse,
            },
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
    fn element(mut self, index: Length, value: Value) -> Work {
        let number = Value::Number(index.number());
        let object = Value::Object(self.items.indices.object);
        let (receiver, args) = if matches!(self.method, Method::Visit(Visit::Reduce)) {
            let Some(accumulator) = self.items.argument else {
                self.items.argument = Some(value);
                return Work::Scan(self);
            };
            (
                Value::Undefined,
                Arguments::Four([accumulator, value, number, object]),
            )
        } else {
            (
                self.items.argument.unwrap_or(Value::Undefined),
                Arguments::Three([value, number, object]),
            )
        };
        Work::Yield(Step::Call {
            callee: self.items.callback,
            receiver,
            args,
            resume: Resume(Next::Callback(self, index, value)),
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
                    return Ok(Work::Write(self, result, None));
                }
                Transform::Filter => {
                    return Ok(if to_boolean(heap, result)? {
                        Work::Write(self, element, None)
                    } else {
                        Work::Scan(self)
                    });
                }
                Transform::FlatMap => {
                    if let Value::Object(object) = result
                        && let ObjectKind::Array { length, .. } = heap.kind(object)?
                    {
                        let end = usize::try_from(length).map_err(|_| Fault::Overflow)?;
                        let inner = Indices {
                            object,
                            start: 0,
                            end,
                            reverse: false,
                        };
                        return Ok(Work::Flatten(self, inner));
                    }
                    return Ok(Work::Write(self, result, None));
                }
            },
        };
        let value = match visit {
            Visit::ForEach => None,
            Visit::Reduce => {
                self.items.argument = Some(result);
                None
            }
            Visit::Find => to_boolean(heap, result)?.then_some(element),
            Visit::FindIndex => to_boolean(heap, result)?.then_some(Value::Number(index.number())),
            Visit::Some => to_boolean(heap, result)?.then_some(Value::Boolean(true)),
            Visit::Every => (!to_boolean(heap, result)?).then_some(Value::Boolean(false)),
        };
        Ok(if let Some(value) = value {
            Work::Yield(Step::Complete(BuiltinStep::Return(value)))
        } else {
            Work::Scan(self)
        })
    }

    const fn finish(self) -> Step {
        let value = match self.method {
            Method::Collect(output) => Value::Object(output.object),
            Method::Visit(visit) => match visit {
                Visit::ForEach | Visit::Find => Value::Undefined,
                Visit::FindIndex => Value::Number(-1.0),
                Visit::Some => Value::Boolean(false),
                Visit::Every => Value::Boolean(true),
                Visit::Reduce => {
                    let Some(accumulator) = self.items.argument else {
                        return TYPE_ERROR;
                    };
                    accumulator
                }
            },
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
        step: CallStep<array_species::Resume>,
    ) -> Result<Work, Fault<E>> {
        let CallStep::Complete(BuiltinStep::Return(value)) = step else {
            return Ok(Work::Yield(
                step.map_resume(|next| Resume(Next::Species(self, kind, next))),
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
struct Indices {
    object: ObjectId,
    reverse: bool,
    start: usize,
    end: usize,
}

impl Indices {
    /// Take one position from the captured range. Values are read live,
    /// including after an intervening guest call.
    fn next<E>(&mut self) -> Result<Option<Length>, Fault<E>> {
        if self.start == self.end {
            return Ok(None);
        }
        let index = if self.reverse {
            self.end = self.end.checked_sub(1).ok_or(Fault::InvalidState)?;
            self.end
        } else {
            let index = self.start;
            self.start = self.start.checked_add(1).ok_or(Fault::Overflow)?;
            index
        };
        Ok(Some(Length::new(index).ok_or(Fault::InvalidState)?))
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
        } else if let ArrayMethod::FlatMap = method {
            Some(Self::Collect(Transform::FlatMap))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Visit {
    ForEach,
    Some,
    Every,
    Find,
    FindIndex,
    Reduce,
}

#[derive(Clone, Copy, Debug)]
enum Transform {
    Map,
    Filter,
    FlatMap,
}

#[derive(Clone, Copy, Debug)]
struct Output {
    kind: Transform,
    object: ObjectId,
    next: usize,
}

enum Work {
    Yield(Step),
    Species(Items, Transform),
    Scan(Iteration),
    Flatten(Iteration, Indices),
    Write(Iteration, Value, Option<Indices>),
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
        loop {
            budget.charge(host, Resource::Fuel, 1)?;
            self = match self {
                Self::Yield(step) => return Ok(step),
                Self::Species(items, kind) => {
                    let length = if matches!(kind, Transform::Map) {
                        items.indices.end
                    } else {
                        0
                    };
                    let step = pin!(array_species::begin(
                        host,
                        budget,
                        heap,
                        items.indices.object,
                        length
                    ))
                    .await?;
                    items.species(kind, step)?
                }
                Self::Scan(mut iteration) => {
                    let Some(index) = iteration.items.indices.next()? else {
                        return Ok(iteration.finish());
                    };
                    let object = iteration.items.indices.object;
                    match pin!(array_like::element_get(
                        host,
                        budget,
                        heap,
                        object,
                        index.get()
                    ))
                    .await?
                    {
                        Some(Get::Getter(callee)) => {
                            return Ok(getter(callee, object, Next::Element(iteration, index)));
                        }
                        Some(Get::Value(value)) => iteration.element(index, value),
                        None if matches!(
                            iteration.method,
                            Method::Visit(Visit::Find | Visit::FindIndex)
                        ) =>
                        {
                            iteration.element(index, Value::Undefined)
                        }
                        None => Self::Scan(iteration),
                    }
                }
                Self::Flatten(iteration, mut inner) => {
                    if let Some(index) = inner.next()? {
                        match pin!(array_like::element_get(
                            host,
                            budget,
                            heap,
                            inner.object,
                            index.get()
                        ))
                        .await?
                        {
                            Some(Get::Getter(callee)) => {
                                return Ok(getter(
                                    callee,
                                    inner.object,
                                    Next::Inner(iteration, inner),
                                ));
                            }
                            Some(Get::Value(value)) => Self::Write(iteration, value, Some(inner)),
                            None => Self::Flatten(iteration, inner),
                        }
                    } else {
                        Self::Scan(iteration)
                    }
                }
                Self::Write(mut iteration, value, inner) => {
                    let Method::Collect(output) = &mut iteration.method else {
                        return Err(Fault::InvalidState);
                    };
                    // FlattenIntoArray rejects an additional element at 2^53 - 1.
                    if output.next >= Length::MAX.get()
                        || !pin!(array_write::define(
                            host,
                            budget,
                            heap,
                            output.object,
                            output.next,
                            value
                        ))
                        .await?
                    {
                        return Ok(TYPE_ERROR);
                    }
                    output.next = output.next.checked_add(1).ok_or(Fault::Overflow)?;
                    if let Some(inner) = inner {
                        Self::Flatten(iteration, inner)
                    } else {
                        Self::Scan(iteration)
                    }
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
    budget.charge(host, Resource::Fuel, 1)?;
    let reverse = matches!(
        method,
        ArrayMethod::FindLast | ArrayMethod::FindLastIndex | ArrayMethod::ReduceRight
    );
    let method = Method::from_array(method).ok_or(Fault::Unsupported)?;
    if call.new_target.is_some() {
        return Ok(TYPE_ERROR);
    }
    let callback = call.arg(0);
    let argument = call.args.get(1).copied();
    heap.check_value(callback)?;
    if let Some(value) = argument {
        heap.check_value(value)?;
    }
    let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? else {
        return Ok(TYPE_ERROR);
    };
    let start = Start {
        object,
        callback,
        argument,
        method,
        reverse,
    };
    let step = pin!(array_length::begin(host, budget, heap, object)).await?;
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
    budget.charge(host, Resource::Fuel, 1)?;
    let value = match result {
        Ok(value) => value,
        Err(reason) => {
            heap.check_value(reason)?;
            return Ok(Step::Complete(BuiltinStep::Throw(reason)));
        }
    };
    heap.check_value(value)?;
    let work = match resume.0 {
        Next::Length(start, next) => {
            let step = pin!(array_length::resume(host, budget, heap, next, Ok(value))).await?;
            start.length(heap, step)?
        }
        Next::Species(items, kind, next) => {
            let step = pin!(array_species::resume(host, budget, heap, next, Ok(value))).await?;
            items.species(kind, step)?
        }
        Next::Element(iteration, index) => iteration.element(index, value),
        Next::Callback(iteration, index, element) => {
            iteration.returned(heap, index, element, value)?
        }
        Next::Inner(iteration, inner) => Work::Write(iteration, value, Some(inner)),
    };
    pin!(work.run(host, budget, heap)).await
}

const fn getter(callee: ObjectId, object: ObjectId, next: Next) -> Step {
    Step::Call {
        callee,
        receiver: Value::Object(object),
        args: Arguments::None,
        resume: Resume(next),
    }
}
