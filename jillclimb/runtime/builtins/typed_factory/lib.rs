//! Typed array constructors and static factories on metered guest frames.
#![no_std]

use core::convert::identity;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::ElementType;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::WorkStep::Run;
use jillclimb_call::{Call, CallStep, ErrorKind, WorkStep, map_into};
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{TypedArrayMethod, WellKnownSymbol};
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault};
use jillclimb_typed_create::Layout;
use jillclimb_typed_items::{Items, Source};
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;
use jillclimb_view_reference::Pending;

const TYPE: WorkStep<Resume> = Run(Complete(Error(ErrorKind::Type)));

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Construct(ElementType),
    From,
    Of,
}

impl Method {
    pub const fn select(method: TypedArrayMethod) -> Option<Self> {
        if let Some(element) = jillclimb_typed_create::element(method) {
            Some(Self::Construct(element))
        } else if matches!(method, TypedArrayMethod::From) {
            Some(Self::From)
        } else if matches!(method, TypedArrayMethod::Of) {
            Some(Self::Of)
        } else {
            None
        }
    }

    /// Check the static factory's receiver before reading a mapper or
    /// source. The VM supplies constructor metadata from retained code.
    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        is_constructor: impl FnOnce(&mut Budget, &Heap<H>, ObjectId) -> Result<bool, Fault<H::Error>>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.heap.check_payer(views.budget)?;
        let target = if matches!(self, Self::Construct(_)) {
            call.new_target
        } else if call.new_target.is_none()
            && let Value::Object(callee) = call.receiver
            && is_constructor(views.budget, views.heap, callee)?
        {
            Some(callee)
        } else {
            None
        };
        views.budget.charge_fuel(views.host, 1).await?;
        let Some(callee) = target else {
            return Ok(TYPE);
        };
        match self {
            Self::Construct(element) => {
                let step = pin!(jillclimb_typed_constructor::begin(views, element, call)).await?;
                pin!(constructor(views, step)).await
            }
            Self::Of => {
                let data = Data {
                    target: Target::Of(callee),
                    source: Source::List,
                    length: Length::new(call.args.len()).ok_or(Fault::Overflow)?,
                };
                pin!(data.create(views, call.args)).await
            }
            Self::From => {
                let mapper = call.arg(1);
                let mapper = if matches!(mapper, Value::Undefined) {
                    None
                } else if let Value::Object(id) = mapper
                    && views.heap.kind(id)?.is_callable()
                {
                    Some((id, call.arg(2)))
                } else {
                    return Ok(TYPE);
                };
                pin!(Target::From(callee, mapper).acquire(views, call.arg(0))).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Stage);

impl Resume {
    // Only suspensions need store identities. Keep completed constructors
    // on the direct return path even when no cursor can be issued.
    fn bind<H, R>(
        views: &mut Views<'_, H>,
        step: WorkStep<R>,
        phase: impl FnOnce(R) -> Phase,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
        R: Copy,
    {
        let next = match step {
            Run(Complete(done)) => return Ok(Run(Complete(done))),
            Run(CallStep::Call { resume, .. } | CallStep::Forward { resume, .. })
            | WorkStep::Prepare { resume, .. } => resume,
        };
        let pending = Pending::new(views, phase(next))?;
        Ok(step.map_resume(|_| Self(Stage::Preparing(pending))))
    }

    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        args: &[Value],
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        // Share one result slot across polls on the guest's native stack.
        let mut output = Err(Fault::InvalidState);
        let phase = match self.0 {
            Stage::Preparing(next) => next.enter(views)?,
            Stage::Items(list, next) => {
                next.check_stores(views)?;
                views.budget.charge_fuel(views.host, 1).await?;
                pin!(map_into(
                    pin!(next.resume(views, list.values(args, registers), result)),
                    |step| Run(step.map_resume(|next| Self(Stage::Items(list, next)))),
                    &mut output
                ))
                .await;
                return output;
            }
        };
        views.budget.charge_fuel(views.host, 1).await?;
        match phase {
            Phase::Constructor(next) => {
                let step = pin!(next.resume(views, result)).await?;
                pin!(map_into(
                    pin!(constructor(views, step)),
                    identity,
                    &mut output
                ))
                .await
            }
            // Write collected items without nesting a read poll.
            Phase::Collect(target, next) => {
                match next.resume(views.host, views.budget, views.heap, registers, result)? {
                    jillclimb_iterator_list::Progress::Step(step) => {
                        return Self::bind(views, step, |next| Phase::Collect(target, next));
                    }
                    jillclimb_iterator_list::Progress::Done => {
                        let length = Length::new(registers.len()).ok_or(Fault::Overflow)?;
                        let data = Data {
                            target,
                            source: Source::List,
                            length,
                        };
                        pin!(map_into(
                            pin!(data.create(views, registers)),
                            identity,
                            &mut output
                        ))
                        .await
                    }
                }
            }
            Phase::Read(target, next) => {
                pin!(map_into(
                    pin!(next.resume(views, target, result)),
                    identity,
                    &mut output
                ))
                .await
            }
            Phase::Create(data, next) => {
                let list = data.target.list().values(args, registers);
                let step = pin!(next.resume(views, result)).await?;
                pin!(map_into(
                    pin!(data.created(views, list, step)),
                    identity,
                    &mut output
                ))
                .await
            }
        }
        output
    }
}

/// Item traversal already binds both stores. Transfer the reply check
/// to it without adding another stamp to the metered continuation.
#[derive(Clone, Copy, Debug)]
enum Stage {
    Preparing(Pending<Phase>),
    Items(List, jillclimb_typed_items::Resume),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Constructor(jillclimb_typed_constructor::Resume),
    Read(Target, Read),
    Collect(Target, jillclimb_iterator_list::Resume),
    Create(Data, jillclimb_typed_species::Resume),
}

/// Only the variadic factory reads the original argument window. No
/// callback identity or constructor operand comes from that window.
#[derive(Clone, Copy, Debug)]
enum List {
    Arguments,
    Registers,
}

impl List {
    const fn values<'a>(self, args: &'a [Value], registers: &'a [Value]) -> &'a [Value] {
        match self {
            Self::Arguments => args,
            Self::Registers => registers,
        }
    }
}

/// Look up the iterator method or capture the array-like length before indexed reads.
#[derive(Clone, Copy, Debug)]
enum Read {
    Method(Value),
    Length(Receiver, jillclimb_array_length::Resume),
}

impl Read {
    async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        target: Target,
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self {
            Self::Method(source) => {
                let method = match result {
                    Ok(value) => value,
                    Err(reason) => {
                        views.heap.check_value(reason)?;
                        return Ok(Run(Complete(Throw(reason))));
                    }
                };
                pin!(target.method(views, source, method)).await
            }
            Self::Length(receiver, next) => {
                let step = pin!(jillclimb_array_length::resume(
                    views.host,
                    views.budget,
                    views.heap,
                    next,
                    result
                ))
                .await?;
                pin!(target.length(views, receiver, step)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Construct(Layout),
    From(ObjectId, Option<(ObjectId, Value)>),
    Of(ObjectId),
}

impl Target {
    const fn list(self) -> List {
        match self {
            Self::Of(_) => List::Arguments,
            Self::Construct(_) | Self::From(..) => List::Registers,
        }
    }

    const fn mapper(self) -> Option<(ObjectId, Value)> {
        match self {
            Self::From(_, mapper) => mapper,
            Self::Construct(_) | Self::Of(_) => None,
        }
    }

    async fn acquire<H>(
        self,
        views: &mut Views<'_, H>,
        source: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let key = PropertyKey::Symbol(views.heap.well_known(WellKnownSymbol::Iterator)?);
        let step = pin!(jillclimb_proxy_trap::read_key_v(
            views.host,
            views.budget,
            views.heap,
            source,
            key
        ))
        .await?;
        let Complete(Return(method)) = step else {
            return Resume::bind(views, Run(step), |()| {
                Phase::Read(self, Read::Method(source))
            });
        };
        pin!(self.method(views, source, method)).await
    }

    async fn method<H>(
        self,
        views: &mut Views<'_, H>,
        value: Value,
        method: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        if matches!(method, Value::Null | Value::Undefined) {
            let Some(mut source) = Receiver::new(value) else {
                return Ok(TYPE);
            };
            let step = pin!(jillclimb_array_length::of(
                views.host,
                views.budget,
                views.heap,
                &mut source
            ))
            .await?;
            return pin!(self.length(views, source, step)).await;
        }
        // A callable method must run before the first possible end of
        // iteration. Both the method and next are looked up only once.
        let step = jillclimb_iterator_list::from_method(
            views.host,
            views.budget,
            views.heap,
            value,
            method,
        )?;
        Resume::bind(views, step, |next| Phase::Collect(self, next))
    }

    async fn length<H>(
        self,
        views: &mut Views<'_, H>,
        receiver: Receiver,
        step: jillclimb_array_length::Step,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match step {
            jillclimb_array_length::Step::Invoke(step) => Resume::bind(views, Run(step), |next| {
                Phase::Read(self, Read::Length(receiver, next))
            }),
            jillclimb_array_length::Step::Length(length) => {
                let data = Data {
                    target: self,
                    source: Source::Like(receiver),
                    length,
                };
                pin!(data.create(views, &[])).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Data {
    target: Target,
    source: Source,
    length: Length,
}

impl Data {
    /// Iterable input is exhausted here. Array-like indices remain
    /// unread until construction and live result validation finish.
    async fn create<H>(
        self,
        views: &mut Views<'_, H>,
        list: &[Value],
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = match self.target {
            Target::Construct(layout) => {
                let plan = layout.zeros(views, self.length.get())?;
                match pin!(plan.finish(views)).await {
                    Ok(id) => Complete(Return(Value::Object(id))),
                    Err(error) => return Ok(Run(Complete(error.completion()?))),
                }
            }
            Target::From(callee, _) | Target::Of(callee) => {
                jillclimb_typed_species::construct(views, callee, self.length)?
            }
        };
        pin!(self.created(views, list, step)).await
    }

    async fn created<H>(
        self,
        views: &mut Views<'_, H>,
        list: &[Value],
        step: CallStep<jillclimb_typed_species::Resume>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(Value::Object(target))) = step else {
            return Resume::bind(views, Run(step), |next| Phase::Create(self, next));
        };
        let items = Items::new(target, 0, self.length, self.source);
        let step = pin!(items.begin(views, list, self.target.mapper())).await?;
        Ok(Run(step.map_resume(|next| {
            Resume(Stage::Items(self.target.list(), next))
        })))
    }
}

async fn constructor<H>(
    views: &mut Views<'_, H>,
    step: jillclimb_typed_constructor::Step,
) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    match step {
        jillclimb_typed_constructor::Step::Create(plan) => {
            let result = match pin!(plan.finish(views)).await {
                Ok(id) => Return(Value::Object(id)),
                Err(error) => error.completion()?,
            };
            Ok(Run(Complete(result)))
        }
        jillclimb_typed_constructor::Step::Invoke(step) => {
            Resume::bind(views, Run(step), Phase::Constructor)
        }
        jillclimb_typed_constructor::Step::Elements(layout, object) => {
            pin!(Target::Construct(layout).acquire(views, Value::Object(object))).await
        }
    }
}
