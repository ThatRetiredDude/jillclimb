//! Generic synchronous Array factories. The VM retains the arguments,
//! including the mapper and its receiver, across guest callbacks.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use array_write::Set;
use call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind, Source};
use heap::{Heap, HeapHost, index_units};
use intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use iterator_record::{Progress, Record};
use length::Length;
use object_receiver::Receiver;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);

type Step = CallStep<Resume>;

/// The host and realm are borrowed only for the duration of one native step.
pub struct Factory<'a, H: HeapHost, C> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    call: Call<'a>,
    is_constructor: C,
}

impl<'a, H, C> Factory<'a, H, C>
where
    H: HeapHost,
    C: Fn(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
{
    pub const fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
        call: Call<'a>,
        is_constructor: C,
    ) -> Self {
        Self {
            host,
            budget,
            heap,
            call,
            is_constructor,
        }
    }

    pub async fn begin(&mut self, method: ArrayMethod) -> Result<Step, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        if self.call.new_target.is_some() {
            return Ok(Step::Complete(TYPE_ERROR));
        }
        if method == ArrayMethod::Of {
            let length = Length::new(self.call.args.len()).ok_or(Fault::Overflow)?;
            return pin!(self.construct(Input::Arguments(length))).await;
        }
        if method != ArrayMethod::From {
            return Err(Fault::InvalidState);
        }
        let map = self.call.arg(1);
        if !matches!(map, Value::Undefined) && self.callable(map)?.is_none() {
            return Ok(Step::Complete(TYPE_ERROR));
        }
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::Iterator)?);
        let items = self.call.arg(0);
        let found = pin!(access::get_v(self.host, self.budget, self.heap, items, key)).await?;
        match found {
            None => Ok(Step::Complete(TYPE_ERROR)),
            Some(Get::Getter(callee)) => Ok(Step::Call {
                callee,
                receiver: items,
                args: Arguments::None,
                resume: Resume(Phase::Method),
            }),
            Some(Get::Value(method)) => pin!(self.method(method)).await,
        }
    }

    pub async fn resume(
        &mut self,
        resume: Resume,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>> {
        self.budget.charge(self.host, Resource::Fuel, 1)?;
        let (Ok(value) | Err(value)) = result;
        self.heap.check_value(value)?;
        if result.is_err() && !matches!(resume.0, Phase::Iterate(..)) {
            let thrown = BuiltinStep::Throw(value);
            if let Phase::Map(cursor) = resume.0 {
                return self.fail(cursor, thrown);
            }
            return Ok(Step::Complete(thrown));
        }
        match resume.0 {
            Phase::Method => pin!(self.method(value)).await,
            Phase::Length(items, next) => {
                let step = pin!(array_length::resume(
                    self.host,
                    self.budget,
                    self.heap,
                    next,
                    result
                ))
                .await?;
                pin!(self.length(items, step)).await
            }
            Phase::Construct(input) => pin!(self.created(input, value)).await,
            Phase::Open(target, next) => {
                let progress = next.resume(self.host, self.budget, self.heap, result)?;
                self.open(target, progress)
            }
            Phase::Iterate(cursor, next) => {
                // IteratorClose can suppress a new exception. Always pass
                // both completions through the iterator's continuation.
                match next.resume(self.host, self.budget, self.heap, result)? {
                    Progress::Done => pin!(self.finish(cursor.target, cursor.index)).await,
                    Progress::Step(step) => {
                        Ok(step.map_resume(|next| Resume(Phase::Iterate(cursor, next))))
                    }
                    Progress::Value(item) => pin!(self.copy(cursor, Item::Map(item))).await,
                    Progress::Opened(_) => Err(Fault::InvalidState),
                }
            }
            Phase::Get(cursor) => pin!(self.copy(cursor, Item::Map(value))).await,
            Phase::Map(cursor) => pin!(self.copy(cursor, Item::Write(value))).await,
            Phase::Finish(target) => Ok(returned(target)),
        }
    }

    fn callable(&self, value: Value) -> Result<Option<ObjectId>, Fault<H::Error>> {
        if let Value::Object(id) = value
            && self.heap.kind(id)?.is_callable()
        {
            return Ok(Some(id));
        }
        Ok(None)
    }

    async fn method(&mut self, method: Value) -> Result<Step, Fault<H::Error>> {
        if !matches!(method, Value::Undefined | Value::Null) {
            let Some(callee) = self.callable(method)? else {
                return Ok(Step::Complete(TYPE_ERROR));
            };
            return pin!(self.construct(Input::Iterable(callee))).await;
        }
        let mut items = Receiver::new(self.call.arg(0)).ok_or(Fault::InvalidState)?;
        let step = pin!(array_length::of(
            self.host,
            self.budget,
            self.heap,
            &mut items
        ))
        .await?;
        pin!(self.length(items, step)).await
    }

    async fn length(
        &mut self,
        items: Receiver,
        step: array_length::Step,
    ) -> Result<Step, Fault<H::Error>> {
        match step {
            array_length::Step::Invoke(step) => {
                Ok(step.map_resume(|next| Resume(Phase::Length(items, next))))
            }
            array_length::Step::Length(length) => {
                pin!(self.construct(Input::Indexed(items, length))).await
            }
        }
    }

    async fn construct(&mut self, input: Input<ObjectId>) -> Result<Step, Fault<H::Error>> {
        let length = match input {
            Input::Arguments(length) | Input::Indexed(_, length) => Some(length),
            Input::Iterable(_) => None,
        };
        if let Value::Object(callee) = self.call.receiver
            && callee != self.heap.intrinsic(Intrinsic::Array)?
            && (self.is_constructor)(self.budget, self.heap, callee)?
        {
            let args = match length {
                None => Arguments::None,
                Some(n) => Arguments::One(Value::Number(n.number())),
            };
            return Ok(Step::Forward {
                callee,
                receiver: Value::Undefined,
                new_target: Some(callee),
                args: Source::Values(args),
                resume: Resume(Phase::Construct(input)),
            });
        }
        if let Input::Arguments(_) = input {
            let proto = self.heap.intrinsic(Intrinsic::ArrayPrototype)?;
            let done = pin!(array_species::array_from_values(
                self.host,
                self.budget,
                self.heap,
                self.call.args,
                proto
            ))
            .await?;
            return Ok(Step::Complete(done));
        }
        let size = length.map_or(0, Length::get);
        let done = pin!(array_species::array_create(
            self.host,
            self.budget,
            self.heap,
            size,
            None
        ))
        .await?;
        let BuiltinStep::Return(target) = done else {
            return Ok(Step::Complete(done));
        };
        pin!(self.created(input, target)).await
    }

    async fn created(
        &mut self,
        input: Input<ObjectId>,
        value: Value,
    ) -> Result<Step, Fault<H::Error>> {
        let Value::Object(target) = value else {
            return Err(Fault::InvalidState);
        };
        let input = match input {
            Input::Iterable(method) => {
                // Use the method captured before construction.
                let progress = Record::from_method(
                    self.host,
                    self.budget,
                    self.heap,
                    self.call.arg(0),
                    Value::Object(method),
                )?;
                return self.open(target, progress);
            }
            Input::Indexed(source, length) => Input::Indexed(source, length),
            Input::Arguments(length) => Input::Arguments(length),
        };
        let index = Length::new(0).ok_or(Fault::InvalidState)?;
        pin!(self.copy(
            Cursor {
                target,
                input,
                index
            },
            Item::Next
        ))
        .await
    }

    fn open(&mut self, target: ObjectId, progress: Progress) -> Result<Step, Fault<H::Error>> {
        match progress {
            Progress::Step(step) => Ok(step.map_resume(|next| Resume(Phase::Open(target, next)))),
            Progress::Opened(record) => {
                let index = Length::new(0).ok_or(Fault::InvalidState)?;
                let cursor = Cursor {
                    target,
                    index,
                    input: Input::Iterable(record),
                };
                self.next(cursor, record)
            }
            Progress::Value(_) | Progress::Done => Err(Fault::InvalidState),
        }
    }

    fn next(&mut self, cursor: Cursor, record: Record) -> Result<Step, Fault<H::Error>> {
        if cursor.index == Length::MAX {
            return self.fail(cursor, TYPE_ERROR);
        }
        let progress = record.step(self.host, self.budget, self.heap)?;
        cursor.pending(progress)
    }

    async fn copy(&mut self, mut cursor: Cursor, mut item: Item) -> Result<Step, Fault<H::Error>> {
        loop {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let index = cursor.index.get();
            if let Item::Next = item {
                item = match cursor.input {
                    Input::Iterable(record) => return self.next(cursor, record),
                    Input::Indexed(_, end) | Input::Arguments(end) if index >= end.get() => {
                        return pin!(self.finish(cursor.target, end)).await;
                    }
                    Input::Arguments(_) => {
                        Item::Write(*self.call.args.get(index).ok_or(Fault::InvalidState)?)
                    }
                    Input::Indexed(mut source, end) => {
                        let mut digits = [0; 20];
                        let name = index_units(index, &mut digits).ok_or(Fault::InvalidState)?;
                        let got =
                            pin!(source.lookup(self.host, self.budget, self.heap, name)).await?;
                        cursor.input = Input::Indexed(source, end);
                        match got {
                            None => Item::Map(Value::Undefined),
                            Some(Get::Value(value)) => Item::Map(value),
                            Some(Get::Getter(callee)) => {
                                return Ok(Step::Call {
                                    callee,
                                    receiver: source.value(),
                                    args: Arguments::None,
                                    resume: Resume(Phase::Get(cursor)),
                                });
                            }
                        }
                    }
                };
            }
            let value = match item {
                Item::Map(value) => {
                    if let Value::Object(callee) = self.call.arg(1) {
                        return Ok(Step::Call {
                            callee,
                            receiver: self.call.arg(2),
                            args: Arguments::Two([value, Value::Number(cursor.index.number())]),
                            resume: Resume(Phase::Map(cursor)),
                        });
                    }
                    value
                }
                Item::Write(value) => value,
                Item::Next => return Err(Fault::InvalidState),
            };
            if !pin!(array_write::define(
                self.host,
                self.budget,
                self.heap,
                cursor.target,
                index,
                value
            ))
            .await?
            {
                return self.fail(cursor, TYPE_ERROR);
            }
            cursor.index = index
                .checked_add(1)
                .and_then(Length::new)
                .ok_or(Fault::Overflow)?;
            item = Item::Next;
        }
    }

    fn fail(&mut self, cursor: Cursor, error: BuiltinStep) -> Result<Step, Fault<H::Error>> {
        let Input::Iterable(record) = cursor.input else {
            return Ok(Step::Complete(error));
        };
        let progress = record.close(self.host, self.budget, self.heap, error)?;
        cursor.pending(progress)
    }

    async fn finish(&mut self, target: ObjectId, length: Length) -> Result<Step, Fault<H::Error>> {
        Ok(
            match pin!(array_write::set_length(
                self.host,
                self.budget,
                self.heap,
                target,
                length
            ))
            .await?
            {
                Set::Written => returned(target),
                Set::Error(error) => Step::Complete(BuiltinStep::Error(error)),
                Set::Setter(callee) => Step::Call {
                    callee,
                    receiver: Value::Object(target),
                    args: Arguments::One(Value::Number(length.number())),
                    resume: Resume(Phase::Finish(target)),
                },
            },
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

#[derive(Clone, Copy, Debug)]
enum Phase {
    Method,
    Length(Receiver, array_length::Resume),
    Construct(Input<ObjectId>),
    Open(ObjectId, iterator_record::Resume),
    Iterate(Cursor, iterator_record::Resume),
    Get(Cursor),
    Map(Cursor),
    Finish(ObjectId),
}

#[derive(Clone, Copy, Debug)]
struct Cursor {
    target: ObjectId,
    index: Length,
    input: Input<Record>,
}

impl Cursor {
    fn pending<E>(self, progress: Progress) -> Result<Step, Fault<E>> {
        let Progress::Step(step) = progress else {
            return Err(Fault::InvalidState);
        };
        Ok(step.map_resume(|next| Resume(Phase::Iterate(self, next))))
    }
}

/// Before construction the iterable carries the saved @@iterator method.
/// After opening, the record retains the receiver and cached next method.
#[derive(Clone, Copy, Debug)]
enum Input<I> {
    Arguments(Length),
    Indexed(Receiver, Length),
    Iterable(I),
}

enum Item {
    Next,
    Map(Value),
    Write(Value),
}

const fn returned(target: ObjectId) -> Step {
    Step::Complete(BuiltinStep::Return(Value::Object(target)))
}
