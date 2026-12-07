//! Read replacement names in order, including repeated references.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_call::CallStep;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_regexp_substitute::Capture;
use jillclimb_substitution::{Piece, Template};
use jillclimb_value::{PropertyKey, StringId, Value};

/// Only a stored template can contain a named reference. The group
/// value is defined and non-null when the caller creates this scan.
#[derive(Clone, Copy, Debug)]
pub struct Names {
    scan: Template,
    end: usize,
}

impl Names {
    pub const fn new(captures: usize, end: usize) -> Self {
        Self {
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
        source: StringId,
        groups: &mut Value,
        capacity: usize,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let mut scan = self.scan;
        let template = heap.string(source)?;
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
        let wrap = !matches!(*groups, Value::Object(_));
        if wrap {
            pin!(heap.reserve(host, budget, 1, 0)).await?;
        }
        let mut batch = heap.batch();
        let mut id = jillclimb_to_object::to_object_in(host, budget, &mut batch, *groups)?
            .ok_or(Fault::InvalidState)?;
        let key = batch
            .string(source)?
            .get(name.clone())
            .ok_or(Fault::InvalidState)?;
        let step = if let Some(step) =
            jillclimb_proxy_trap::try_read_named(host, budget, &batch, id, key)?
        {
            step
        } else {
            // Only a proxy needs this new spelling. Discard the unobserved
            // wrapper before growth, then reserve and stage both together.
            drop(batch);
            pin!(heap.reserve(host, budget, if wrap { 2 } else { 1 }, name.len())).await?;
            batch = heap.batch();
            id = jillclimb_to_object::to_object_in(host, budget, &mut batch, *groups)?
                .ok_or(Fault::InvalidState)?;
            let key = batch.create_string(host, budget, name.len(), |strings, dest, budget| {
                let units = strings
                    .get(source)
                    .and_then(|s| s.get(name))
                    .ok_or(Fault::InvalidState)?;
                jillclimb_heap::copy(host, budget, units, dest)?;
                Ok(units.len())
            })?;
            jillclimb_proxy_trap::read_key(
                host,
                budget,
                &batch,
                id,
                PropertyKey::String(key),
                Value::Object(id),
            )?
        };
        budget.check(host)?;
        // A getter or trap can observe the receiver. Reuse that exact
        // wrapper for all later reads in this row.
        if !matches!(step, CallStep::Complete(_)) {
            batch.commit();
            *groups = Value::Object(id);
        }
        self.scan = scan;
        Ok(Next::Read(step))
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
    Read(CallStep<()>),
}
