//! Read replacement names in order, including repeated references.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access::Get;
use heap::{Heap, HeapHost};
use policy::{Budget, Fault, Resource};
use regexp_substitute::Capture;
use substitution::{Piece, Template};
use value::{ObjectId, StringId, Value};

/// Only a stored template can contain a named reference. The group
/// value is defined and non-null when the caller creates this scan.
#[derive(Clone, Copy, Debug)]
pub struct Names {
    template: StringId,
    groups: Value,
    scan: Template,
    end: usize,
}

impl Names {
    pub const fn new(template: StringId, groups: Value, captures: usize, end: usize) -> Self {
        Self {
            template,
            groups,
            scan: Template::new(captures, true),
            end,
        }
    }

    /// Prepare work registers before reading a property. Repeated preparation
    /// never replays a getter or an object conversion.
    pub async fn next<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        capacity: usize,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scan = self.scan;
        let template = heap.string(self.template)?;
        let name = loop {
            match scan.next(template, || budget.charge(host, Resource::Fuel, 1))? {
                Some(Piece::Named(range)) => break range,
                Some(_) => {}
                None => return Ok(Next::End(self.end)),
            }
        };
        let need = self
            .end
            .checked_add(Capture::width(1)?)
            .ok_or(Fault::Overflow)?;
        if capacity < need {
            return Ok(Next::Prepare(need));
        }
        self.scan = scan;
        if let Value::Object(id) = self.groups {
            let key = template.get(name).ok_or(Fault::InvalidState)?;
            let read = access::named(host, budget, heap, id, key)?;
            return Ok(Next::read(id, read));
        }

        // A fresh wrapper is observable as the receiver of an inherited
        // getter. Keep its identity for all subsequent reads in this row.
        // If no getter has seen the wrapper, the temporary slot rolls back.
        pin!(heap.reserve(host, budget, 1, 0)).await?;
        let mut batch = heap.batch();
        let id = to_object::to_object_in(host, budget, &mut batch, self.groups)?
            .ok_or(Fault::InvalidState)?;
        let key = batch
            .string(self.template)?
            .get(name)
            .ok_or(Fault::InvalidState)?;
        let read = access::named(host, budget, &batch, id, key)?;
        budget.check(host)?;
        if matches!(read, Get::Getter(_)) {
            self.groups = Value::Object(id);
            batch.commit();
        }
        Ok(Next::read(id, read))
    }

    pub fn save<E>(&mut self, registers: &mut [Value], capture: Capture) -> Result<(), Fault<E>> {
        let output = registers.get_mut(self.end..).ok_or(Fault::Capacity)?;
        capture.write(output, 0)?;
        self.end = self
            .end
            .checked_add(Capture::width(1)?)
            .ok_or(Fault::Overflow)?;
        Ok(())
    }
}

pub enum Next {
    End(usize),
    Prepare(usize),
    Value(Value),
    Getter {
        callee: ObjectId,
        receiver: ObjectId,
    },
}

impl Next {
    const fn read(receiver: ObjectId, read: Get) -> Self {
        match read {
            Get::Value(value) => Self::Value(value),
            Get::Getter(callee) => Self::Getter { callee, receiver },
        }
    }
}
