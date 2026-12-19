//! Resumable synchronous iterator helpers. Every next method, getter
//! and callback runs on guest frames, including nested helper chains.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_error_object::{Diagnostic, TypeMessage};
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Intrinsic, IteratorMethod};
use jillclimb_iterator_argument::{Callback, Count, Role};
use jillclimb_iterator_record::{Progress, Protocol, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_iterator_state::{Cursor, Operation, State};
use jillclimb_policy::{Budget, Fault};
use jillclimb_primitive::Hint;
use jillclimb_value::{ObjectId, Value};

const TYPE_ERROR: BuiltinStep = BuiltinStep::Error(ErrorKind::Type);
const UNDEFINED: BuiltinStep = BuiltinStep::Return(Value::Undefined);
type Step = CallStep<Resume>;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    next: Next,
    realms: Resumption,
}

impl Resume {
    pub async fn resume<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        budget.charge_fuel(host, 1).await?;
        self.realms.activate(heap)?;
        let mut cx = Context {
            host,
            budget,
            heap,
            realms: self.realms,
        };
        let work = match self.next {
            Next::Limit(iterator, operation, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    host, cx.budget, cx.heap, next, result
                ))
                .await?;
                pin!(cx.limit(iterator, operation, step)).await
            }
            Next::Record(read, next) => {
                let item = next.resume(host, cx.budget, cx.heap, result)?;
                match read {
                    Read::Open(op, count) => opened(op, count, item),
                    Read::Item(visit) => cx.item(visit, item),
                    Read::OpenInner(visit) => cx.inner(visit, item),
                }
            }
            Next::Callback(visit, value) => {
                let mut result = result;
                if let (Operation::FlatMap(_), Ok(mapped)) = (visit.cursor.operation, result)
                    && !matches!(mapped, Value::Object(_))
                {
                    let message = TypeMessage {
                        before: "",
                        value: mapped,
                        after: " is not an object",
                    };
                    let id = pin!(message.create(host, cx.budget, cx.heap)).await?;
                    // Close the outer iterator with the original abrupt completion.
                    result = Err(Value::Object(id));
                }
                cx.callback(visit, value, result)
            }
            Next::Close(close, next) => Ok(Work::Close(close, next.resume(result))),
        }?;
        pin!(cx.finish(work)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Limit(ObjectId, Operation, jillclimb_primitive::Resume),
    Record(Read, jillclimb_iterator_record::Resume),
    Callback(Visit, Value),
    Close(Close, jillclimb_iterator_close::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Read {
    Open(Operation, f64),
    Item(Visit),
    OpenInner(Visit),
}

/// While executing, only this native frame retains the cursor.
#[derive(Clone, Copy, Debug)]
struct Visit {
    helper: ObjectId,
    cursor: Cursor,
}

impl Visit {
    const fn outer(self) -> Close {
        Close {
            helper: Some(self.helper),
            outer: self.cursor.iterator,
            inner: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Close {
    helper: Option<ObjectId>,
    outer: ObjectId,
    inner: Option<ObjectId>,
}

impl Close {
    const fn invalid(outer: ObjectId, error: BuiltinStep) -> Work {
        Self {
            helper: None,
            outer,
            inner: None,
        }
        .start(error)
    }

    const fn start(self, result: BuiltinStep) -> Work {
        let count = if self.inner.is_some() { 2 } else { 1 };
        Work::Close(self, jillclimb_iterator_close::CloseAll::new(count, result))
    }

    const fn at(self, n: u32) -> Option<ObjectId> {
        if n == 0 { Some(self.outer) } else { self.inner }
    }
}

enum Work {
    Close(Close, jillclimb_iterator_close::CloseAll),
    Step(CallStep<Next>),
    Create(Cursor),
    Yield(Visit, Value),
    Done(ObjectId),
}

struct Context<'a, H>
where
    H: HeapHost,
{
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    realms: Resumption,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn limit(
        &mut self,
        iterator: ObjectId,
        op: Operation,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Work, Fault<H::Error>> {
        let issue = match step {
            CallStep::Complete(BuiltinStep::Return(value)) => {
                if let Some(n) =
                    jillclimb_coerce::to_number(self.host, self.budget, self.heap, value)?
                {
                    match Count::limit(n) {
                        Ok(count) => return self.open(iterator, op, count.number()),
                        Err(issue) => issue,
                    }
                } else if matches!(value, Value::Symbol(_)) {
                    Diagnostic::Type("iterator limit cannot be a symbol")
                } else if matches!(value, Value::BigInt(_)) {
                    Diagnostic::Type("iterator limit cannot be a BigInt")
                } else {
                    return Err(Fault::InvalidState);
                }
            }
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)) => {
                Diagnostic::Type("cannot convert iterator limit to a number")
            }
            CallStep::Complete(error) => return Ok(Close::invalid(iterator, error)),
            CallStep::Call { .. } | CallStep::Forward { .. } => {
                return Ok(Work::Step(
                    step.map_resume(|r| Next::Limit(iterator, op, r)),
                ));
            }
        };
        let id = pin!(issue.create(self.host, self.budget, self.heap)).await?;
        Ok(Close::invalid(
            iterator,
            BuiltinStep::Throw(Value::Object(id)),
        ))
    }

    fn open(
        &mut self,
        iterator: ObjectId,
        op: Operation,
        count: f64,
    ) -> Result<Work, Fault<H::Error>> {
        opened(
            op,
            count,
            Record::direct(self.host, self.budget, self.heap, iterator)?,
        )
    }

    fn set(&mut self, helper: ObjectId, state: State) -> Result<(), Fault<H::Error>> {
        self.heap.transition(self.host, self.budget, helper, |_| {
            Ok(ObjectKind::IteratorHelper(state))
        })
    }

    fn helper(&mut self, helper: ObjectId, returning: bool) -> Result<Work, Fault<H::Error>> {
        let ObjectKind::IteratorHelper(state) = self.heap.kind(helper)? else {
            return Ok(Work::Step(CallStep::Complete(TYPE_ERROR)));
        };
        let cursor = match state {
            State::Completed => return Ok(Work::Done(helper)),
            State::Executing => return Ok(Work::Step(CallStep::Complete(TYPE_ERROR))),
            // Buffered helpers use metered frame registers while collecting a row.
            State::Buffered(_) => return Err(Fault::InvalidState),
            State::Suspended(cursor) => cursor,
        };
        let visit = Visit { helper, cursor };
        // Returning before the first yield completes the helper before
        // invoking any return getter. Other re-entrant calls must fail.
        if returning && !cursor.yielded {
            self.set(helper, State::Completed)?;
        } else {
            self.realms.enter(self.heap, helper)?;
            self.set(helper, State::Executing)?;
        }
        if returning {
            let mut close = visit.outer();
            if let Operation::Inner { iterator, .. } = cursor.operation {
                close.inner = Some(iterator);
            }
            return Ok(close.start(UNDEFINED));
        }
        self.read(visit)
    }

    fn read(&mut self, visit: Visit) -> Result<Work, Fault<H::Error>> {
        let cursor = visit.cursor;
        if cursor.operation == Operation::Take && cursor.count == 0.0 {
            return Ok(visit.outer().start(UNDEFINED));
        }
        let record = if let Operation::Inner { iterator, next, .. } = cursor.operation {
            Record::captured(iterator, Some(next))
        } else {
            Record::captured(cursor.iterator, cursor.next)
        };
        let progress = if cursor.operation == Operation::Drop && cursor.count > 0.0 {
            record.step_result(self.host, self.budget, self.heap)?
        } else {
            record.step(self.host, self.budget, self.heap)?
        };
        let Progress::Step(step) = progress else {
            return Err(Fault::InvalidState);
        };
        self.reading(visit, step)
    }

    /// Outer step errors end the helper without closing the source.
    /// A failing inner step closes only the still-live outer record.
    fn reading(
        &mut self,
        visit: Visit,
        step: CallStep<jillclimb_iterator_record::Resume>,
    ) -> Result<Work, Fault<H::Error>> {
        if let CallStep::Complete(error) = step {
            if matches!(visit.cursor.operation, Operation::Inner { .. }) {
                return Ok(visit.outer().start(error));
            }
            self.set(visit.helper, State::Completed)?;
            return Ok(Work::Step(CallStep::Complete(error)));
        }
        Ok(Work::Step(
            step.map_resume(|r| Next::Record(Read::Item(visit), r)),
        ))
    }

    fn item(&mut self, mut visit: Visit, item: Progress) -> Result<Work, Fault<H::Error>> {
        let value = match item {
            Progress::Value(value) => value,
            Progress::Step(step) => return self.reading(visit, step),
            Progress::Opened(_) => return Err(Fault::InvalidState),
            Progress::Done => {
                if let Operation::Inner { mapper, .. } = visit.cursor.operation {
                    visit.cursor.operation = Operation::FlatMap(mapper);
                    return self.read(visit);
                }
                return Ok(Work::Done(visit.helper));
            }
        };
        match visit.cursor.operation {
            Operation::Drop if visit.cursor.count > 0.0 => {
                visit.cursor.count -= 1.0;
                return self.read(visit);
            }
            Operation::Take => visit.cursor.count -= 1.0,
            Operation::Drop | Operation::Inner { .. } => (),
            Operation::Map(callee) | Operation::Filter(callee) | Operation::FlatMap(callee) => {
                return Ok(Work::Step(CallStep::Call {
                    callee,
                    receiver: Value::Undefined,
                    args: Arguments::Two([value, Value::Number(visit.cursor.count)]),
                    resume: Next::Callback(visit, value),
                }));
            }
        }
        Ok(Work::Yield(visit, value))
    }

    fn callback(
        &mut self,
        mut visit: Visit,
        value: Value,
        result: Result<Value, Value>,
    ) -> Result<Work, Fault<H::Error>> {
        let mapped = match result {
            Ok(v) => v,
            Err(reason) => return Ok(visit.outer().start(BuiltinStep::Throw(reason))),
        };
        // Store the index of the next callback, including across inner
        // yields. Binary64 addition stops advancing at 2^53.
        visit.cursor.count += 1.0;
        match visit.cursor.operation {
            Operation::Map(_) => Ok(Work::Yield(visit, mapped)),
            Operation::Filter(_) => {
                if jillclimb_coerce::to_boolean(self.heap, mapped)? {
                    Ok(Work::Yield(visit, value))
                } else {
                    self.read(visit)
                }
            }
            Operation::FlatMap(_) => {
                let item =
                    Protocol::Flattenable.object(self.host, self.budget, self.heap, mapped)?;
                self.inner(visit, item)
            }
            Operation::Take | Operation::Drop | Operation::Inner { .. } => Err(Fault::InvalidState),
        }
    }

    fn inner(&mut self, mut visit: Visit, item: Progress) -> Result<Work, Fault<H::Error>> {
        match item {
            Progress::Opened(record) => {
                let Operation::FlatMap(mapper) = visit.cursor.operation else {
                    return Err(Fault::InvalidState);
                };
                let Some(next) = record.next_method() else {
                    return Ok(visit.outer().start(TYPE_ERROR));
                };
                visit.cursor.operation = Operation::Inner {
                    mapper,
                    iterator: record.iterator(),
                    next,
                };
                self.read(visit)
            }
            Progress::Step(CallStep::Complete(error)) => Ok(visit.outer().start(error)),
            Progress::Step(step) => Ok(Work::Step(
                step.map_resume(|r| Next::Record(Read::OpenInner(visit), r)),
            )),
            Progress::Value(_) | Progress::Done => Err(Fault::InvalidState),
        }
    }

    async fn finish(&mut self, work: Work) -> Result<Step, Fault<H::Error>> {
        let (helper, state, value, done) = match work {
            Work::Close(close, pending) => {
                let step =
                    pin!(pending.run(self.host, self.budget, self.heap, |n| Ok(close.at(n))))
                        .await?;
                match (close.helper, step) {
                    (Some(helper), CallStep::Complete(BuiltinStep::Return(_))) => {
                        (helper, State::Completed, Value::Undefined, true)
                    }
                    (helper, step) => {
                        if let Some(id) = helper
                            && matches!(step, CallStep::Complete(_))
                        {
                            self.set(id, State::Completed)?;
                        }
                        return Ok(step.map_resume(|r| Resume {
                            next: Next::Close(close, r),
                            realms: self.realms,
                        }));
                    }
                }
            }
            Work::Step(step) => {
                return Ok(step.map_resume(|next| Resume {
                    next,
                    realms: self.realms,
                }));
            }
            Work::Create(cursor) => {
                let prototype = self.heap.intrinsic(Intrinsic::IteratorHelperPrototype)?;
                pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
                let kind = ObjectKind::IteratorHelper(State::Suspended(cursor));
                let id = self
                    .heap
                    .create_object(self.host, self.budget, kind, Some(prototype))?;
                return Ok(Step::Complete(BuiltinStep::Return(Value::Object(id))));
            }
            Work::Yield(mut visit, value) => {
                visit.cursor.yielded = true;
                (visit.helper, State::Suspended(visit.cursor), value, false)
            }
            Work::Done(helper) => (helper, State::Completed, Value::Undefined, true),
        };
        pin!(self.heap.reserve(
            self.host,
            self.budget,
            jillclimb_iterator_result::SLOTS,
            jillclimb_iterator_result::UNITS
        ))
        .await?;
        let mut batch = self.heap.batch();
        let result = self
            .realms
            .create(self.host, self.budget, &mut batch, value, done)?;
        batch.commit_kind(
            self.host,
            self.budget,
            helper,
            ObjectKind::IteratorHelper(state),
        )?;
        Ok(Step::Complete(BuiltinStep::Return(Value::Object(result))))
    }
}

/// Validate the receiver and arguments before capturing next. Argument
/// errors close the source even if its next getter is missing or throws.
pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    method: IteratorMethod,
    call: Call<'_>,
) -> Result<Step, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.charge_fuel(host, 1).await?;
    let Value::Object(iterator) = call.receiver else {
        return Ok(Step::Complete(TYPE_ERROR));
    };
    let realms = Resumption::new(heap.realm());
    let mut cx = Context {
        host,
        budget,
        heap,
        realms,
    };
    let work = if matches!(
        method,
        IteratorMethod::HelperNext | IteratorMethod::HelperReturn
    ) {
        cx.helper(iterator, method == IteratorMethod::HelperReturn)
    } else if matches!(method, IteratorMethod::Take | IteratorMethod::Drop) {
        let op = if method == IteratorMethod::Take {
            Operation::Take
        } else {
            Operation::Drop
        };
        let step = pin!(jillclimb_primitive::begin(
            host,
            cx.budget,
            cx.heap,
            call.arg(0),
            Hint::Number
        ))
        .await?;
        pin!(cx.limit(iterator, op, step)).await
    } else {
        let role = if method == IteratorMethod::Filter {
            Role::Predicate
        } else if matches!(method, IteratorMethod::Map | IteratorMethod::FlatMap) {
            Role::Mapper
        } else {
            return Err(Fault::InvalidState);
        };
        let argument = pin!(role.read(host, cx.budget, cx.heap, call.arg(0))).await?;
        match argument {
            Callback::Rejected(error) => Ok(Close::invalid(
                iterator,
                BuiltinStep::Throw(Value::Object(error)),
            )),
            Callback::Callable(callback) => {
                let op = if method == IteratorMethod::Map {
                    Operation::Map(callback)
                } else if method == IteratorMethod::Filter {
                    Operation::Filter(callback)
                } else {
                    Operation::FlatMap(callback)
                };
                cx.open(iterator, op, 0.0)
            }
        }
    }?;
    pin!(cx.finish(work)).await
}

fn opened<E>(operation: Operation, count: f64, item: Progress) -> Result<Work, Fault<E>> {
    match item {
        Progress::Opened(record) => Ok(Work::Create(Cursor {
            iterator: record.iterator(),
            next: record.next_method(),
            operation,
            count,
            yielded: false,
        })),
        Progress::Step(step) => {
            Ok(Work::Step(step.map_resume(|r| {
                Next::Record(Read::Open(operation, count), r)
            })))
        }
        Progress::Value(_) | Progress::Done => Err(Fault::InvalidState),
    }
}
