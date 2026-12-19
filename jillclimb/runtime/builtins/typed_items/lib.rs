//! Ordered reads, optional mapping and integer-indexed writes for typed arrays.
#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::HeapHost;
use jillclimb_length::Length;
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::Fault;
use jillclimb_typed_index::Index;
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;
use jillclimb_view_reference::{Assignment, Pending, Success};

/// The caller supplies the same list across suspensions. Retain the
/// mapping function and its receiver, but never a buffer witness.
#[derive(Clone, Copy, Debug)]
pub struct Items {
    target: ObjectId,
    source: Source,
    offset: usize,
    count: usize,
    index: usize,
}

impl Items {
    pub const fn new(target: ObjectId, offset: usize, length: Length, source: Source) -> Self {
        Self {
            target,
            source,
            offset,
            count: length.get(),
            index: 0,
        }
    }

    pub async fn begin<H>(
        self,
        views: &mut Views<'_, H>,
        list: &[Value],
        mapper: Option<(ObjectId, Value)>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.heap.check_payer(views.budget)?;
        self.check(list)?;
        pin!(self.run(views, list, mapper, Input::Next)).await
    }

    const fn check<E>(&self, list: &[Value]) -> Result<(), Fault<E>> {
        if matches!(self.source, Source::List) && list.len() != self.count {
            return Err(Fault::Capacity);
        }
        Ok(())
    }

    async fn run<H>(
        mut self,
        views: &mut Views<'_, H>,
        list: &[Value],
        mapper: Option<(ObjectId, Value)>,
        mut input: Input,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        views.budget.check(views.host)?;
        while self.index < self.count {
            views.budget.charge_fuel(views.host, 1).await?;
            let value = match input {
                Input::Next => {
                    let step = pin!(self.read(views, list)).await?;
                    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                        if let CallStep::Complete(done) = step {
                            return Ok(CallStep::Complete(done));
                        }
                        let owner = Pending::new(views, ())?;
                        return Ok(step.map_resume(|()| Resume {
                            items: self,
                            mapper,
                            phase: Phase::Read(owner),
                        }));
                    };
                    value
                }
                Input::Read(value) | Input::Mapped(value) => value,
            };
            if let Some((callee, receiver)) = mapper
                && !matches!(input, Input::Mapped(_))
            {
                let index = Length::new(self.index).ok_or(Fault::Overflow)?;
                let index = Value::Number(index.number());
                let args = if let Source::Typed(source) = self.source {
                    Arguments::Three([value, index, Value::Object(source)])
                } else {
                    Arguments::Two([value, index])
                };
                return Ok(CallStep::Call {
                    callee,
                    receiver,
                    args,
                    resume: Resume {
                        items: self,
                        mapper,
                        phase: Phase::Map(Pending::new(views, ())?),
                    },
                });
            }
            let index = self.offset.checked_add(self.index).ok_or(Fault::Overflow)?;
            self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            let step = pin!(jillclimb_view_reference::assign(
                views,
                self.target,
                Index::At(index),
                value,
                Success::Undefined
            ))
            .await?;
            match step {
                CallStep::Complete(BuiltinStep::Return(_)) => (),
                CallStep::Complete(done) => return Ok(CallStep::Complete(done)),
                CallStep::Call { .. } | CallStep::Forward { .. } => {
                    return Ok(step.map_resume(|next| Resume {
                        items: self,
                        mapper,
                        phase: Phase::Write(next),
                    }));
                }
            }
            input = Input::Next;
        }
        Ok(CallStep::Complete(BuiltinStep::Return(Value::Object(
            self.target,
        ))))
    }

    async fn read<H>(
        &mut self,
        views: &mut Views<'_, H>,
        list: &[Value],
    ) -> Result<CallStep<()>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let value = match &mut self.source {
            Source::Like(source) => {
                let mut digits = [0; 20];
                let key = jillclimb_heap::index_units(self.index, &mut digits)
                    .ok_or(Fault::InvalidState)?;
                return pin!(source.get(views.host, views.budget, views.heap, key)).await;
            }
            Source::Typed(object) => pin!(views.get(*object, Index::At(self.index)))
                .await?
                .unwrap_or(Value::Undefined),
            Source::List => *list.get(self.index).ok_or(Fault::Capacity)?,
        };
        Ok(CallStep::Complete(BuiltinStep::Return(value)))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Source {
    List,
    Like(Receiver),
    Typed(ObjectId),
}

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    items: Items,
    mapper: Option<(ObjectId, Value)>,
    phase: Phase,
}

impl Resume {
    /// Admit a reply before the enclosing method charges or propagates a throw.
    pub fn check_stores<H>(&self, views: &Views<'_, H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self.phase {
            Phase::Read(owner) | Phase::Map(owner) => owner.enter(views),
            Phase::Write(next) => next.check_stores(views),
        }
    }

    pub async fn resume<H>(
        self,
        views: &mut Views<'_, H>,
        list: &[Value],
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        self.check_stores(views)?;
        views.budget.check(views.host)?;
        self.items.check(list)?;
        let value = match result {
            Ok(value) => value,
            Err(value) => {
                views.heap.check_value(value)?;
                return Ok(CallStep::Complete(BuiltinStep::Throw(value)));
            }
        };
        views.heap.check_value(value)?;
        let input = match self.phase {
            Phase::Read(_) => Input::Read(value),
            Phase::Map(_) => Input::Mapped(value),
            Phase::Write(next) => {
                let step = pin!(next.resume(views, Ok(value))).await?;
                if !matches!(step, CallStep::Complete(BuiltinStep::Return(_))) {
                    return Ok(step.map_resume(|next| Self {
                        phase: Phase::Write(next),
                        ..self
                    }));
                }
                Input::Next
            }
        };
        pin!(self.items.run(views, list, self.mapper, input)).await
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Read(Pending<()>),
    Map(Pending<()>),
    Write(Assignment),
}

enum Input {
    Next,
    Read(Value),
    Mapped(Value),
}
