//! Typed array constructors and static factories on metered guest frames.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::ElementType;
use jillclimb_buffers::BufferHost;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::Complete;
use jillclimb_call::WorkStep::Run;
use jillclimb_call::{Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::{TypedArrayMethod, WellKnownSymbol};
use jillclimb_iterator_record::Record;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Fault, Resource};
use jillclimb_typed_create::Layout;
use jillclimb_typed_items::{Items, Source};
use jillclimb_value::{ObjectId, PropertyKey, Value};
use jillclimb_view_access::Views;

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
    pub fn target<E>(
        self,
        call: Call<'_>,
        is_constructor: impl FnOnce(ObjectId) -> Result<bool, Fault<E>>,
    ) -> Result<Option<ObjectId>, Fault<E>> {
        if matches!(self, Self::Construct(_)) {
            return Ok(call.new_target);
        }
        if call.new_target.is_none()
            && let Value::Object(callee) = call.receiver
            && is_constructor(callee)?
        {
            return Ok(Some(callee));
        }
        Ok(None)
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        target: Option<ObjectId>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        let Some(target) = target else {
            return Ok(TYPE);
        };
        match self {
            Self::Construct(element) => {
                let step = pin!(jillclimb_typed_constructor::begin(views, element, call)).await?;
                pin!(constructor(views, call, step)).await
            }
            Self::Of => {
                let length = Length::new(call.args.len()).ok_or(Fault::Overflow)?;
                let data = Data {
                    target: Target::Of(target),
                    source: Source::List,
                    length,
                };
                pin!(data.create(views, call, &[])).await
            }
            Self::From => {
                let mapper = call.arg(1);
                if !matches!(mapper, Value::Undefined)
                    && !matches!(mapper,Value::Object(id) if views.heap.kind(id)?.is_callable())
                {
                    return Ok(TYPE);
                }
                pin!(Target::From(target).acquire(views, call)).await
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Resume(Phase);

impl Resume {
    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.charge(views.host, Resource::Fuel, 1)?;
        match self.0 {
            Phase::Constructor(next) => {
                let step = pin!(next.resume(views, call, result)).await?;
                pin!(constructor(views, call, step)).await
            }
            Phase::Read(target, next) => {
                pin!(next.resume(views, call, target, registers, result)).await
            }
            Phase::Create(data, next) => {
                let step = pin!(next.resume(views, result)).await?;
                pin!(data.created(views, call, registers, step)).await
            }
            Phase::Items(target, next) => {
                let list = target.list(call, registers);
                let step = pin!(next.resume(views, list, target.mapper(call), result)).await?;
                Ok(Run(step.map_resume(|next| Self(Phase::Items(target, next)))))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Constructor(jillclimb_typed_constructor::Resume),
    Read(Target, Read),
    Create(Data, jillclimb_typed_species::Resume),
    Items(Target, jillclimb_typed_items::Resume),
}

/// Collect an iterable before constructing a destination, or capture an
/// array-like receiver and its length before reading any of its elements.
#[derive(Clone, Copy, Debug)]
enum Read {
    Method,
    Length(Receiver, jillclimb_array_length::Resume),
    Collect(jillclimb_iterator_list::Resume),
}

impl Read {
    async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        target: Target,
        registers: &mut [Value],
        result: Result<Value, Value>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self {
            Self::Method => {
                let method = match result {
                    Ok(value) => value,
                    Err(reason) => {
                        views.heap.check_value(reason)?;
                        return Ok(Run(Complete(Throw(reason))));
                    }
                };
                pin!(target.method(views, call, method)).await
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
                pin!(target.length(views, call, receiver, step)).await
            }
            Self::Collect(next) => {
                match next.resume(views.host, views.budget, views.heap, registers, result)? {
                    jillclimb_iterator_list::Progress::Step(step) => Ok(
                        step.map_resume(|next| Resume(Phase::Read(target, Self::Collect(next))))
                    ),
                    jillclimb_iterator_list::Progress::Done => {
                        let length = Length::new(registers.len()).ok_or(Fault::Overflow)?;
                        let data = Data {
                            target,
                            source: Source::List,
                            length,
                        };
                        pin!(data.create(views, call, registers)).await
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Target {
    Construct(Layout),
    From(ObjectId),
    Of(ObjectId),
}

impl Target {
    const fn list<'a>(self, call: Call<'a>, registers: &'a [Value]) -> &'a [Value] {
        if matches!(self, Self::Of(_)) {
            call.args
        } else {
            registers
        }
    }

    fn mapper(self, call: Call<'_>) -> Option<(ObjectId, Value)> {
        if matches!(self, Self::From(_))
            && let Value::Object(callee) = call.arg(1)
        {
            return Some((callee, call.arg(2)));
        }
        None
    }

    async fn acquire<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let key = PropertyKey::Symbol(views.heap.well_known(WellKnownSymbol::Iterator)?);
        let step = pin!(jillclimb_proxy_trap::read_key_v(
            views.host,
            views.budget,
            views.heap,
            call.arg(0),
            key
        ))
        .await?;
        let Complete(Return(method)) = step else {
            return Ok(Run(
                step.map_resume(|()| Resume(Phase::Read(self, Read::Method)))
            ));
        };
        pin!(self.method(views, call, method)).await
    }

    async fn method<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        method: Value,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let value = call.arg(0);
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
            return pin!(self.length(views, call, source, step)).await;
        }
        let first = Record::from_method(views.host, views.budget, views.heap, value, method)?;
        // A callable method must run before the first possible end of
        // iteration. Both the method and next are looked up only once.
        let jillclimb_iterator_list::Progress::Step(step) =
            jillclimb_iterator_list::begin(views.host, views.budget, views.heap, first)?
        else {
            return Err(Fault::InvalidState);
        };
        Ok(step.map_resume(|next| Resume(Phase::Read(self, Read::Collect(next)))))
    }

    async fn length<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        receiver: Receiver,
        step: jillclimb_array_length::Step,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match step {
            jillclimb_array_length::Step::Invoke(step) => {
                Ok(Run(step.map_resume(|next| {
                    Resume(Phase::Read(self, Read::Length(receiver, next)))
                })))
            }
            jillclimb_array_length::Step::Length(length) => {
                let data = Data {
                    target: self,
                    source: Source::Like(receiver),
                    length,
                };
                pin!(data.create(views, call, &[])).await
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
        call: Call<'_>,
        registers: &[Value],
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let step = match self.target {
            Target::Construct(layout) => {
                let plan =
                    layout.allocate(self.length.get(), jillclimb_typed_create::Source::Zeros);
                match pin!(plan.finish(views)).await {
                    Ok(id) => Complete(Return(Value::Object(id))),
                    Err(error) => return Ok(Run(Complete(error.completion()?))),
                }
            }
            Target::From(callee) | Target::Of(callee) => {
                jillclimb_typed_species::construct(views, callee, self.length)?
            }
        };
        pin!(self.created(views, call, registers, step)).await
    }

    async fn created<H>(
        self,
        views: &mut Views<'_, H>,
        call: Call<'_>,
        registers: &[Value],
        step: CallStep<jillclimb_typed_species::Resume>,
    ) -> Result<WorkStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let Complete(Return(Value::Object(target))) = step else {
            return Ok(Run(
                step.map_resume(|next| Resume(Phase::Create(self, next)))
            ));
        };
        let items = Items::new(target, 0, self.length, self.source);
        let list = self.target.list(call, registers);
        let step = pin!(items.begin(views, list, self.target.mapper(call))).await?;
        Ok(Run(step.map_resume(|next| {
            Resume(Phase::Items(self.target, next))
        })))
    }
}

async fn constructor<H>(
    views: &mut Views<'_, H>,
    call: Call<'_>,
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
            Ok(Run(step.map_resume(|next| Resume(Phase::Constructor(next)))))
        }
        jillclimb_typed_constructor::Step::Elements(layout) => {
            pin!(Target::Construct(layout).acquire(views, call)).await
        }
    }
}
