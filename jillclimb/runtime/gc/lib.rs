//! One iterative trace across the realm's indexed stores. Revisit the same
//! edges to rewrite them after assigning dense, order-preserving indices.
#![no_std]

use core::convert::Infallible;

use jillclimb_policy::Fault;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, SymbolId, Value};

pub type Result<T = ()> = core::result::Result<T, Fault<Infallible>>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Space {
    Heap,
    Environment,
    Program,
    Buffer,
    Collection,
    BigInt,
    Job,
    Suspension,
}

impl Space {
    pub const ALL: [Self; 8] = [
        Self::Heap,
        Self::Environment,
        Self::Program,
        Self::Buffer,
        Self::Collection,
        Self::BigInt,
        Self::Job,
        Self::Suspension,
    ];
    const fn ordinal(self) -> usize {
        match self {
            Self::Heap => 0,
            Self::Environment => 1,
            Self::Program => 2,
            Self::Buffer => 3,
            Self::Collection => 4,
            Self::BigInt => 5,
            Self::Job => 6,
            Self::Suspension => 7,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct GcSlot {
    next: Option<(Space, u32)>,
    link: Option<(Space, u32)>,
    mapped: Option<u32>,
    child: Option<(Space, u32)>,
    sibling: Option<(Space, u32)>,
}

pub struct Gc<'a> {
    slots: &'a mut [GcSlot],
    lengths: [usize; 8],
    starts: [usize; 8],
    head: Option<(Space, u32)>,
    marking: bool,
    cancelled: &'a (dyn Fn() -> bool + Sync),
    work: usize,
}

impl<'a> Gc<'a> {
    pub fn new(
        slots: &'a mut [GcSlot],
        lengths: [usize; 8],
        cancelled: &'a (dyn Fn() -> bool + Sync),
    ) -> Result<Self> {
        let mut starts = [0; 8];
        let mut total = 0usize;
        for (start, len) in starts.iter_mut().zip(lengths) {
            *start = total;
            total = total.checked_add(len).ok_or(Fault::Overflow)?;
        }
        if total != slots.len() {
            return Err(Fault::Capacity);
        }
        for slot in slots.iter_mut() {
            if cancelled() {
                return Err(Fault::Cancelled);
            }
            *slot = GcSlot::default();
        }
        Ok(Self {
            slots,
            lengths,
            starts,
            head: None,
            marking: true,
            cancelled,
            work: total,
        })
    }

    pub fn check(&mut self) -> Result {
        self.work = self.work.checked_add(1).ok_or(Fault::Overflow)?;
        if (self.cancelled)() {
            return Err(Fault::Cancelled);
        }
        Ok(())
    }

    pub const fn work(&self) -> usize {
        self.work
    }

    pub const fn marking(&self) -> bool {
        self.marking
    }

    fn offset(&self, space: Space, id: u32) -> Result<usize> {
        let id = usize::try_from(id).map_err(|_| Fault::Overflow)?;
        let i = space.ordinal();
        if id >= *self.lengths.get(i).ok_or(Fault::InvalidState)? {
            return Err(Fault::InvalidState);
        }
        self.starts
            .get(i)
            .ok_or(Fault::InvalidState)?
            .checked_add(id)
            .ok_or(Fault::Overflow)
    }

    pub fn mapped(&self, space: Space, id: u32) -> Result<Option<u32>> {
        Ok(self
            .slots
            .get(self.offset(space, id)?)
            .ok_or(Fault::Capacity)?
            .mapped)
    }

    /// Ownership sometimes runs opposite to the direction of a stored link.
    /// Register those edges before draining the mark stack.
    pub fn link(&mut self, from: Space, id: u32, to: Space, other: u32) -> Result {
        let offset = self.offset(from, id)?;
        let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        if slot.link.is_some_and(|prev| prev != (to, other)) {
            return Err(Fault::InvalidState);
        }
        slot.link = Some((to, other));
        Ok(())
    }

    /// Attach a record before visiting its owner. A live weak table can
    /// attach its entries to unmarked keys during the trace.
    pub fn attach(&mut self, space: Space, id: u32, owner: Space, parent: u32) -> Result {
        let a = self.offset(space, id)?;
        let b = self.offset(owner, parent)?;
        let sibling = self
            .slots
            .get_mut(b)
            .ok_or(Fault::Capacity)?
            .child
            .replace((space, id));
        self.slots.get_mut(a).ok_or(Fault::Capacity)?.sibling = sibling;
        Ok(())
    }

    pub fn index(&mut self, space: Space, id: u32) -> Result<u32> {
        self.check()?;
        let offset = self.offset(space, id)?;
        let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
        if let Some(mapped) = slot.mapped {
            return Ok(mapped);
        }
        if !self.marking {
            return Err(Fault::InvalidState);
        }
        slot.mapped = Some(id);
        slot.next = self.head;
        self.head = Some((space, id));
        Ok(id)
    }

    pub fn pop(&mut self) -> Result<Option<(Space, u32)>> {
        let Some((space, id)) = self.head else {
            return Ok(None);
        };
        let slot = self
            .slots
            .get(self.offset(space, id)?)
            .ok_or(Fault::Capacity)?;
        self.head = slot.next;
        let mut child = slot.child;
        if let Some((to, other)) = slot.link {
            self.index(to, other)?;
        }
        while let Some((kind, index)) = child {
            let offset = self.offset(kind, index)?;
            child = self
                .slots
                .get_mut(offset)
                .ok_or(Fault::Capacity)?
                .sibling
                .take();
            self.index(kind, index)?;
        }
        Ok(Some((space, id)))
    }

    pub fn plan(&mut self) -> Result {
        for (start, len) in self.starts.into_iter().zip(self.lengths) {
            let end = start.checked_add(len).ok_or(Fault::Overflow)?;
            let mut next = 0u32;
            for offset in start..end {
                self.check()?;
                let slot = self.slots.get_mut(offset).ok_or(Fault::Capacity)?;
                if slot.mapped.is_some() {
                    slot.mapped = Some(next);
                    next = next.checked_add(1).ok_or(Fault::Overflow)?;
                }
            }
        }
        self.marking = false;
        Ok(())
    }

    pub fn object(&mut self, id: ObjectId) -> Result<ObjectId> {
        Ok(ObjectId::new(self.index(Space::Heap, id.index())?))
    }

    pub fn string(&mut self, id: StringId) -> Result<StringId> {
        if jillclimb_string_unit::get(id).is_some() {
            return Ok(id);
        }
        Ok(StringId::new(self.index(Space::Heap, id.index())?))
    }

    pub fn symbol(&mut self, id: SymbolId) -> Result<SymbolId> {
        Ok(SymbolId::new(self.index(Space::Heap, id.index())?))
    }

    pub fn bigint(&mut self, id: BigIntId) -> Result<BigIntId> {
        Ok(BigIntId::new(self.index(Space::BigInt, id.index())?))
    }

    pub fn key(&mut self, key: PropertyKey) -> Result<PropertyKey> {
        Ok(match key {
            PropertyKey::String(id) => PropertyKey::String(self.string(id)?),
            PropertyKey::Symbol(id) => PropertyKey::Symbol(self.symbol(id)?),
        })
    }

    pub fn value(&mut self, value: Value) -> Result<Value> {
        Ok(match value {
            Value::String(id) => Value::String(self.string(id)?),
            Value::Symbol(id) => Value::Symbol(self.symbol(id)?),
            Value::Object(id) => Value::Object(self.object(id)?),
            Value::BigInt(id) => Value::BigInt(self.bigint(id)?),
            Value::Undefined | Value::Null | Value::Boolean(_) | Value::Number(_) => value,
        })
    }
}
