//! Publish a typed element and its dependent heap result together.
#![no_std]

use jillclimb_array_iterator::Item;
use jillclimb_bigint_storage::{BigIntHost, Prepared};
use jillclimb_heap::{ArrayStep, Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, Value};

pub enum Element<'a, H: BigIntHost> {
    Immediate(&'a H, &'a mut Budget, Value),
    Integer(Prepared<'a, H>),
}

impl<H> Element<'_, H>
where
    H: BigIntHost + HeapHost,
{
    pub fn descriptor(self, heap: &mut Heap<H>, writable: bool) -> Result<Value, Fault<H::Error>> {
        let mut batch = heap.batch();
        let object = self.stage(|host, budget, value| {
            let desc = jillclimb_descriptor_value::from_descriptor(
                host,
                budget,
                &mut batch,
                Descriptor {
                    configurable: writable,
                    enumerable: true,
                    kind: Kind::Data { value, writable },
                },
            )?;
            budget.check(host)?;
            Ok((desc, move |_: &H, _: &mut Budget| {
                batch.commit();
                Ok(())
            }))
        })?;
        Ok(Value::Object(object))
    }

    pub fn item(self, heap: &mut Heap<H>, step: ArrayStep) -> Result<ObjectId, Fault<H::Error>> {
        let mut batch = heap.batch();
        self.stage(move |host, budget, value| {
            let result = Item::for_step(&step).create(host, budget, &mut batch, value)?;
            Ok((result, move |host: &H, budget: &mut Budget| {
                batch.commit_array_step(host, budget, step)
            }))
        })
    }

    fn stage<T, P>(
        self,
        create: impl FnOnce(&H, &mut Budget, Value) -> Result<(T, P), Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>>
    where
        P: FnOnce(&H, &mut Budget) -> Result<(), Fault<H::Error>>,
    {
        match self {
            Self::Immediate(host, budget, value) => {
                let (result, publish) = create(host, budget, value)?;
                publish(host, budget)?;
                Ok(result)
            }
            Self::Integer(integer) => {
                jillclimb_bigint_storage::stage(integer, |host, budget, id| {
                    create(host, budget, Value::BigInt(id))
                })
            }
        }
    }
}
