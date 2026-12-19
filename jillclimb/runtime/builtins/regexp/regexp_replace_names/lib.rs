//! Read replacement names in order, including repeated references.
#![no_std]

use core::pin::pin;

use jillclimb_call::CallStep;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_policy::{Budget, Fault};
use jillclimb_regexp_substitute::Capture;
use jillclimb_substitution::{Piece, Reference, Template};
use jillclimb_value::{PropertyKey, StringId, Value};

/// Only a stored template can contain a named reference. The group
/// value is defined and non-null when the caller creates this scan.
#[derive(Clone, Copy, Debug)]
pub struct Names {
    source: StringId,
    scan: Template,
    end: usize,
}

impl Names {
    pub fn new(source: StringId, captures: usize, end: usize) -> Self {
        Self {
            source,
            scan: Template::new(captures, true),
            end,
        }
    }

    /// Prepare work registers before reading a property. Repeated preparation
    /// never replays a getter or an object conversion.
    pub async fn next<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        groups: &mut Value,
        capacity: usize,
    ) -> Result<Next, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let Self {
            source, mut scan, ..
        } = self;
        let template = heap.string(source)?;
        let name = loop {
            match scan.next_funded(host, budget, template).await? {
                Some(Piece::Capture(Reference::Named(range))) => break range,
                Some(_) => {}
                None => return Ok(Next::End(self.end)),
            }
        };
        let need = self
            .end
            .checked_add(Capture::width(1)?)
            .ok_or(Fault::Overflow)?;
        if capacity < need {
            return Ok(Next::Prepare(need, self));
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
        Ok(Next::Read(
            step,
            Pending(Self {
                source,
                scan,
                end: need,
            }),
        ))
    }
}

/// A property lookup has advanced the template. Its continuation cannot
/// advance again until the corresponding pair occupies its reserved slot.
#[derive(Clone, Copy, Debug)]
pub struct Pending(Names);

impl Pending {
    pub fn save<E>(self, registers: &mut [Value], capture: Capture) -> Result<Names, Fault<E>> {
        let names = self.0;
        capture.write_last(registers.get_mut(..names.end).ok_or(Fault::Capacity)?)?;
        Ok(names)
    }
}

pub enum Next {
    End(usize),
    Prepare(usize, Names),
    Read(CallStep<()>, Pending),
}
