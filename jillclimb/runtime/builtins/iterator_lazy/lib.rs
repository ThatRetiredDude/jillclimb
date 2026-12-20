//! Resumable synchronous iterator helpers. Every next method, getter
//! and callback runs on guest frames, including nested helper chains.
#![no_std]

use core::pin::pin;

use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_error_object::{Diagnostic, TypeMessage};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_intrinsic::{Intrinsic, IteratorMethod};
use jillclimb_iterator_argument::{Callback, Count, Role};
use jillclimb_iterator_record::{Acquisition, Opening, Progress, Protocol, Record};
use jillclimb_iterator_result::Resumption;
use jillclimb_iterator_state::{
    Advanced, Inner, LazyYield, Limit, Position, Remaining, Start, State, Yielded,
};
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
    origin: PendingGetter<()>,
}

impl Resume {
    pub fn preserves_throw<H>(&self, heap: &Heap<H>) -> bool
    where
        H: HeapHost,
    {
        matches!(&self.next, Next::Close(_, next) if next.preserves_throw(heap))
    }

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
        self.origin.enter(heap)?;
        heap.check_payer(budget)?;
        budget.charge_fuel(host, 1).await?;
        self.realms.activate(heap)?;
        let mut cx = Context {
            host,
            budget,
            heap,
            realms: self.realms,
            origin: self.origin,
        };
        let work = match self.next {
            Next::Limit(iterator, operation, next) => {
                let step = pin!(jillclimb_primitive::resume(
                    host, cx.budget, cx.heap, next, result
                ))
                .await?;
                pin!(cx.limit(iterator, operation, step)).await
            }
            Next::Open(op, next) => Ok(opened(op, next.resume(host, cx.budget, cx.heap, result)?)),
            Next::OpenInner(visit, mapper, index, next) => {
                let item = next.resume(host, cx.budget, cx.heap, result)?;
                cx.inner(visit, mapper, index, item)
            }
            Next::Item(visit, action, next) => {
                let item = next.resume(host, cx.budget, cx.heap, result)?;
                cx.item(visit, action, item)
            }
            Next::Callback(visit, op, index, value) => {
                let mut result = result;
                if let (Transform::FlatMap(_), Ok(mapped)) = (op, result)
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
                cx.callback(visit, op, index, value, result)
            }
            Next::Close(close, next) => Ok(Work::Close(close, next.resume(result))),
        }?;
        pin!(cx.finish(work)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Limit(ObjectId, Limited, jillclimb_primitive::Resume),
    Open(Start, Opening),
    OpenInner(Visit, ObjectId, Advanced, Opening),
    Item(Visit, Action, jillclimb_iterator_record::Resume),
    Callback(Visit, Transform, Advanced, Value),
    Close(Close, jillclimb_iterator_close::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Limited {
    Take,
    Drop,
}

#[derive(Clone, Copy, Debug)]
enum Transform {
    Map(ObjectId),
    Filter(ObjectId),
    FlatMap(ObjectId),
}

/// The next outer or inner step and its successful continuation.
#[derive(Clone, Copy, Debug)]
enum Action {
    Skip(Remaining),
    One,
    Inner(Inner, Advanced),
    Callback(Transform, Option<Advanced>),
}

impl Action {
    fn drop(limit: Limit) -> Self {
        match limit.decrement() {
            Some(n) => Self::Skip(n),
            None => Self::One,
        }
    }

    /// An exhausted take must close without calling next.
    fn next(position: Position) -> Option<Self> {
        Some(match position {
            Position::Start(start) => match start {
                Start::Take(n) => {
                    n.decrement()?;
                    Self::One
                }
                Start::Drop(n) => Self::drop(n),
                Start::Map(f) => Self::Callback(Transform::Map(f), None),
                Start::Filter(f) => Self::Callback(Transform::Filter(f), None),
                Start::FlatMap(f) => Self::Callback(Transform::FlatMap(f), None),
            },
            Position::Yielded(yielded) => match yielded {
                Yielded::Take(n) => {
                    n.limit().decrement()?;
                    Self::One
                }
                Yielded::Dropped => Self::One,
                Yielded::Map(f, n) => Self::Callback(Transform::Map(f), Some(n)),
                Yielded::Filter(f, n) => Self::Callback(Transform::Filter(f), Some(n)),
                Yielded::Inner(inner, index) => Self::Inner(inner, index),
            },
        })
    }
}

/// While executing, only this native frame retains the cursor.
#[derive(Clone, Copy, Debug)]
struct Visit {
    helper: ObjectId,
    record: Record,
}

impl Visit {
    const fn outer(self) -> Close {
        Close {
            helper: Some(self.helper),
            outer: self.record.iterator(),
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
    Create(Record, Start),
    Yield(ObjectId, LazyYield, Value),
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
    origin: PendingGetter<()>,
}

impl<H> Context<'_, H>
where
    H: HeapHost,
{
    async fn limit(
        &mut self,
        iterator: ObjectId,
        op: Limited,
        step: CallStep<jillclimb_primitive::Resume>,
    ) -> Result<Work, Fault<H::Error>> {
        let issue = match step {
            CallStep::Complete(BuiltinStep::Return(value)) => {
                if let Some(n) =
                    jillclimb_coerce::to_number(self.host, self.budget, self.heap, value)?
                {
                    match Count::limit(n) {
                        Ok(count) => {
                            return self.open(
                                iterator,
                                match op {
                                    Limited::Take => Start::Take(count),
                                    Limited::Drop => Start::Drop(count),
                                },
                            );
                        }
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

    fn open(&mut self, iterator: ObjectId, op: Start) -> Result<Work, Fault<H::Error>> {
        Ok(opened(
            op,
            Record::direct(self.host, self.budget, self.heap, iterator)?,
        ))
    }

    fn helper(&mut self, helper: ObjectId, returning: bool) -> Result<Work, Fault<H::Error>> {
        let ObjectKind::IteratorHelper(state) = self.heap.kind(helper)? else {
            return Ok(Work::Step(CallStep::Complete(TYPE_ERROR)));
        };
        let cursor = match state {
            State::Completed => return Ok(Work::Done(helper)),
            State::Executing(_) | State::Reading(_) => {
                return Ok(Work::Step(CallStep::Complete(TYPE_ERROR)));
            }
            // Buffered helpers use metered frame registers while collecting a row.
            State::Buffered(_) => return Err(Fault::InvalidState),
            State::Suspended(cursor) => cursor,
        };
        let visit = Visit {
            helper,
            record: Record::captured(cursor.iterator, cursor.next),
        };
        // Returning before the first yield completes the helper before
        // invoking any return getter. Other re-entrant calls must fail.
        if !returning || cursor.position.yielded() {
            self.realms.enter(self.heap, helper)?;
        }
        self.heap
            .begin_lazy_step(self.host, self.budget, helper, cursor, returning)?;
        if returning {
            let mut close = visit.outer();
            if let Position::Yielded(Yielded::Inner(Inner { iterator, .. }, _)) = cursor.position {
                close.inner = Some(iterator);
            }
            return Ok(close.start(UNDEFINED));
        }
        match Action::next(cursor.position) {
            Some(action) => self.read(visit, action),
            None => Ok(visit.outer().start(UNDEFINED)),
        }
    }

    fn read(&mut self, visit: Visit, action: Action) -> Result<Work, Fault<H::Error>> {
        let record = if let Action::Inner(Inner { iterator, next, .. }, _) = action {
            Record::captured(iterator, Some(next))
        } else {
            visit.record
        };
        let step = if matches!(action, Action::Skip(_)) {
            record.step_result(self.host, self.budget, self.heap)?
        } else {
            record.step(self.host, self.budget, self.heap)?
        };
        self.reading(visit, action, step)
    }

    /// Outer step errors end the helper without closing the source.
    /// A failing inner step closes only the still-live outer record.
    fn reading(
        &mut self,
        visit: Visit,
        action: Action,
        step: CallStep<jillclimb_iterator_record::Resume>,
    ) -> Result<Work, Fault<H::Error>> {
        if let CallStep::Complete(error) = step {
            if matches!(action, Action::Inner(..)) {
                return Ok(visit.outer().start(error));
            }
            self.heap
                .finish_lazy_step(self.host, self.budget, visit.helper)?;
            return Ok(Work::Step(CallStep::Complete(error)));
        }
        Ok(Work::Step(
            step.map_resume(|r| Next::Item(visit, action, r)),
        ))
    }

    fn item(
        &mut self,
        visit: Visit,
        action: Action,
        item: Progress,
    ) -> Result<Work, Fault<H::Error>> {
        let value = match item {
            Progress::Value(value) => value,
            Progress::Step(step) => return self.reading(visit, action, step),
            Progress::Done => {
                if let Action::Inner(Inner { mapper, .. }, index) = action {
                    return self.read(
                        visit,
                        Action::Callback(Transform::FlatMap(mapper), Some(index)),
                    );
                }
                return Ok(Work::Done(visit.helper));
            }
        };
        let yielded = match action {
            Action::Skip(n) => return self.read(visit, Action::drop(n.limit())),
            Action::One => LazyYield::One,
            Action::Inner(Inner { iterator, next, .. }, index) => LazyYield::Inner {
                iterator,
                next,
                index,
            },
            Action::Callback(op, current) => {
                let (Transform::Map(callee)
                | Transform::Filter(callee)
                | Transform::FlatMap(callee)) = op;
                let (count, index) = match current {
                    None => (0.0, Advanced::FIRST),
                    Some(i) => (i.number(), i.advance()),
                };
                return Ok(Work::Step(CallStep::Call {
                    callee,
                    receiver: Value::Undefined,
                    args: Arguments::Two([value, Value::Number(count)]),
                    resume: Next::Callback(visit, op, index, value),
                }));
            }
        };
        Ok(Work::Yield(visit.helper, yielded, value))
    }

    fn callback(
        &mut self,
        visit: Visit,
        op: Transform,
        index: Advanced,
        value: Value,
        result: Result<Value, Value>,
    ) -> Result<Work, Fault<H::Error>> {
        let mapped = match result {
            Ok(v) => v,
            Err(reason) => return Ok(visit.outer().start(BuiltinStep::Throw(reason))),
        };
        match op {
            Transform::Map(_) => Ok(Work::Yield(visit.helper, LazyYield::One, mapped)),
            Transform::Filter(_) => {
                if jillclimb_coerce::to_boolean(self.heap, mapped)? {
                    Ok(Work::Yield(visit.helper, LazyYield::Filter(index), value))
                } else {
                    self.read(visit, Action::Callback(op, Some(index)))
                }
            }
            Transform::FlatMap(mapper) => {
                let item =
                    Protocol::Flattenable.object(self.host, self.budget, self.heap, mapped)?;
                self.inner(visit, mapper, index, item)
            }
        }
    }

    fn inner(
        &mut self,
        visit: Visit,
        mapper: ObjectId,
        index: Advanced,
        item: Acquisition,
    ) -> Result<Work, Fault<H::Error>> {
        match item {
            Acquisition::Opened(record) => {
                let Some(next) = record.next_method() else {
                    return Ok(visit.outer().start(TYPE_ERROR));
                };
                self.read(
                    visit,
                    Action::Inner(
                        Inner {
                            mapper,
                            iterator: record.iterator(),
                            next,
                        },
                        index,
                    ),
                )
            }
            Acquisition::Step(CallStep::Complete(error)) => Ok(visit.outer().start(error)),
            Acquisition::Step(step) => Ok(Work::Step(
                step.map_resume(|r| Next::OpenInner(visit, mapper, index, r)),
            )),
        }
    }

    async fn finish(&mut self, work: Work) -> Result<Step, Fault<H::Error>> {
        let (helper, state, value, done) = match work {
            Work::Close(close, pending) => {
                let step =
                    pin!(pending.run(self.host, self.budget, self.heap, |_, n| Ok(close.at(n))))
                        .await?;
                match (close.helper, step) {
                    (Some(helper), CallStep::Complete(BuiltinStep::Return(_))) => {
                        (helper, None, Value::Undefined, true)
                    }
                    (helper, step) => {
                        if let Some(id) = helper
                            && matches!(step, CallStep::Complete(_))
                        {
                            self.heap.finish_lazy_step(self.host, self.budget, id)?;
                        }
                        return Ok(step.map_resume(|r| Resume {
                            next: Next::Close(close, r),
                            origin: self.origin,
                            realms: self.realms,
                        }));
                    }
                }
            }
            Work::Step(step) => {
                return Ok(step.map_resume(|next| Resume {
                    next,
                    realms: self.realms,
                    origin: self.origin,
                }));
            }
            Work::Create(record, start) => {
                let prototype = self.heap.intrinsic(Intrinsic::IteratorHelperPrototype)?;
                pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
                let id = self.heap.create_lazy_helper(
                    self.host,
                    self.budget,
                    record.iterator(),
                    record.next_method(),
                    start,
                    Some(prototype),
                )?;
                return Ok(Step::Complete(BuiltinStep::Return(Value::Object(id))));
            }
            Work::Yield(helper, yielded, value) => (helper, Some(yielded), value, false),
            Work::Done(helper) => (helper, None, Value::Undefined, true),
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
        batch.commit_lazy_step(self.host, self.budget, helper, state)?;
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
    heap.check_payer(budget)?;
    budget.charge_fuel(host, 1).await?;
    let Value::Object(iterator) = call.receiver else {
        return Ok(Step::Complete(TYPE_ERROR));
    };
    // Claims must succeed before an executing marker becomes visible.
    let origin = heap.suspend_getter(())?;
    let realms = Resumption::new(heap.realm());
    let mut cx = Context {
        host,
        budget,
        heap,
        realms,
        origin,
    };
    let work = if matches!(
        method,
        IteratorMethod::HelperNext | IteratorMethod::HelperReturn
    ) {
        cx.helper(iterator, method == IteratorMethod::HelperReturn)
    } else if matches!(method, IteratorMethod::Take | IteratorMethod::Drop) {
        let op = if method == IteratorMethod::Take {
            Limited::Take
        } else {
            Limited::Drop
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
                    Start::Map(callback)
                } else if method == IteratorMethod::Filter {
                    Start::Filter(callback)
                } else {
                    Start::FlatMap(callback)
                };
                cx.open(iterator, op)
            }
        }
    }?;
    pin!(cx.finish(work)).await
}

fn opened(operation: Start, item: Acquisition) -> Work {
    match item {
        Acquisition::Opened(record) => Work::Create(record, operation),
        Acquisition::Step(step) => Work::Step(step.map_resume(|r| Next::Open(operation, r))),
    }
}
