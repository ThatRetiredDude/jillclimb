//! Declarative environment records (ECMA-262 §9.1). Names are interned
//! string handles. Closures retain the environment, sharing its bindings.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::num::NonZeroU32;

use policy::{Budget, Fault, Host, Resource};
use value::{StringId, Value};

/// Buffers must be exclusive and both views must expose the same storage.
pub trait EnvironmentHost: Host {
    type EnvironmentBuffer: AsRef<[EnvironmentSlot]> + AsMut<[EnvironmentSlot]>;

    fn environment_buffer(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::EnvironmentBuffer, Self::Error>>;
}

/// Index zero is the declarative part of the global environment. Each
/// subsequent index denotes either a nested scope or one binding.
pub struct Environments<H: EnvironmentHost> {
    global: Scope,
    slots: Option<H::EnvironmentBuffer>,
    len: usize,
    capacity: usize,
}

impl<H: EnvironmentHost> Environments<H> {
    pub const fn new() -> Self {
        Self {
            global: Scope {
                outer: None,
                head: None,
            },
            slots: None,
            len: 0,
            capacity: 0,
        }
    }

    /// Reserve additional records before entering a scope or creating
    /// bindings. A failed or cancelled growth preserves the existing records.
    pub async fn reserve(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        let count = self.len.checked_add(additional).ok_or(Fault::Overflow)?;
        if count <= self.capacity {
            return Ok(());
        }
        u32::try_from(count).map_err(|_| Fault::Overflow)?;
        let (mut slots, mut memory) = budget
            .storage(host, count, || host.environment_buffer(count))
            .await?;
        if let Some(previous) = &self.slots {
            let source = previous.as_ref().get(..self.len).ok_or(Fault::Capacity)?;
            let target = slots.as_mut().get_mut(..self.len).ok_or(Fault::Capacity)?;
            for (src, dst) in source.iter().zip(target) {
                memory.charge(host, Resource::Fuel, 1)?;
                *dst = *src;
            }
            let old_bytes = self
                .capacity
                .checked_mul(size_of::<EnvironmentSlot>())
                .ok_or(Fault::Overflow)?;
            memory.release(Resource::MemoryBytes, old_bytes)?;
        }
        self.slots = Some(slots);
        self.capacity = count;
        memory.keep();
        Ok(())
    }

    pub fn nest(&mut self, outer: EnvironmentId) -> Result<EnvironmentId, Fault<H::Error>> {
        self.scope(outer)?;
        let (index, len) = self.stage(Record::Scope(Scope {
            outer: Some(outer),
            head: None,
        }))?;
        self.len = len;
        Ok(EnvironmentId(index.get()))
    }

    pub fn outer(&self, id: EnvironmentId) -> Result<Option<EnvironmentId>, Fault<H::Error>> {
        Ok(self.scope(id)?.outer)
    }

    pub fn own(
        &self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
        let mut next = self.scope(id)?.head;
        while let Some(index) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let binding = self.binding(index)?;
            if binding.name == name {
                return Ok(Some(index));
            }
            next = binding.previous;
        }
        Ok(None)
    }

    pub fn resolve(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        let mut next = Some(start);
        while let Some(id) = next {
            if let Some(binding) = self.own(host, budget, id, name)? {
                return Ok(Some(binding));
            }
            next = self.outer(id)?;
        }
        Ok(None)
    }

    /// Declaration instantiation checks name conflicts before reaching this
    /// operation. Only direct bindings can be targets of imports.
    pub fn create(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
        name: StringId,
        kind: BindingKind,
    ) -> Result<BindingId, Fault<H::Error>> {
        if self.own(host, budget, id, name)?.is_some() {
            return Err(Fault::InvalidState);
        }
        if let BindingKind::Import(target) = kind
            && matches!(self.binding(target)?.kind, BindingKind::Import(_))
        {
            return Err(Fault::InvalidState);
        }
        let (index, len) = self.stage(Record::Binding(Binding {
            previous: self.scope(id)?.head,
            name,
            kind,
            value: None,
        }))?;
        let binding = BindingId(index);
        if id == EnvironmentId::GLOBAL {
            self.global.head = Some(binding);
        } else {
            let Record::Scope(scope) = self.record_mut(id.index())? else {
                return Err(Fault::InvalidState);
            };
            scope.head = Some(binding);
        }
        self.len = len;
        Ok(binding)
    }

    pub fn initialize(&mut self, id: BindingId, value: Value) -> Result<(), Fault<H::Error>> {
        let binding = self.binding_mut(id)?;
        if binding.value.is_some() || matches!(binding.kind, BindingKind::Import(_)) {
            return Err(Fault::InvalidState);
        }
        binding.value = Some(value);
        Ok(())
    }

    /// An uninitialized binding yields `None` and must produce a guest
    /// `ReferenceError` even in a `typeof` expression.
    pub fn get(&self, id: BindingId) -> Result<Option<Value>, Fault<H::Error>> {
        let binding = self.binding(id)?;
        if let BindingKind::Import(target) = binding.kind {
            return Ok(self.binding(target)?.value);
        }
        Ok(binding.value)
    }

    pub fn set(
        &mut self,
        id: BindingId,
        value: Value,
        strict: bool,
    ) -> Result<Assignment, Fault<H::Error>> {
        let binding = self.binding_mut(id)?;
        // The indirect binding itself is initialized even when its target
        // still belongs to the temporal dead zone.
        if binding.value.is_none() && !matches!(binding.kind, BindingKind::Import(_)) {
            return Ok(Assignment::Uninitialized);
        }
        Ok(match binding.kind {
            BindingKind::Mutable => {
                binding.value = Some(value);
                Assignment::Done
            }
            BindingKind::FunctionName if !strict => Assignment::Done,
            BindingKind::Immutable | BindingKind::FunctionName | BindingKind::Import(_) => {
                Assignment::Immutable
            }
        })
    }

    fn stage(&mut self, record: Record) -> Result<(NonZeroU32, usize), Fault<H::Error>> {
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        if len > self.capacity {
            return Err(Fault::Capacity);
        }
        let index = NonZeroU32::try_from(u32::try_from(len).map_err(|_| Fault::Overflow)?)
            .map_err(|_| Fault::InvalidState)?;
        let slots = self.slots.as_mut().ok_or(Fault::Capacity)?;
        slots.as_mut().get_mut(self.len).ok_or(Fault::Capacity)?.0 = record;
        Ok((index, len))
    }

    fn position(&self, index: u32) -> Result<usize, Fault<H::Error>> {
        let offset = usize::try_from(index).map_err(|_| Fault::Overflow)?;
        if offset > self.len {
            return Err(Fault::InvalidState);
        }
        offset.checked_sub(1).ok_or(Fault::InvalidState)
    }

    fn record(&self, index: u32) -> Result<&Record, Fault<H::Error>> {
        let offset = self.position(index)?;
        let slots = self.slots.as_ref().ok_or(Fault::InvalidState)?;
        Ok(&slots.as_ref().get(offset).ok_or(Fault::Capacity)?.0)
    }

    fn record_mut(&mut self, index: u32) -> Result<&mut Record, Fault<H::Error>> {
        let offset = self.position(index)?;
        let slots = self.slots.as_mut().ok_or(Fault::InvalidState)?;
        Ok(&mut slots.as_mut().get_mut(offset).ok_or(Fault::Capacity)?.0)
    }

    fn scope(&self, id: EnvironmentId) -> Result<&Scope, Fault<H::Error>> {
        if id == EnvironmentId::GLOBAL {
            return Ok(&self.global);
        }
        let Record::Scope(scope) = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(scope)
    }

    fn binding(&self, id: BindingId) -> Result<&Binding, Fault<H::Error>> {
        let Record::Binding(binding) = self.record(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }

    fn binding_mut(&mut self, id: BindingId) -> Result<&mut Binding, Fault<H::Error>> {
        let Record::Binding(binding) = self.record_mut(id.index())? else {
            return Err(Fault::InvalidState);
        };
        Ok(binding)
    }
}

impl<H: EnvironmentHost> Default for Environments<H> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnvironmentId(u32);

impl EnvironmentId {
    pub const GLOBAL: Self = Self(0);

    pub const fn index(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindingId(NonZeroU32);

impl BindingId {
    pub const fn index(self) -> u32 {
        self.0.get()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindingKind {
    Mutable,
    Immutable,
    /// The inner name of a named function expression ignores sloppy writes.
    FunctionName,
    Import(BindingId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum Assignment {
    Done,
    Uninitialized,
    Immutable,
}

#[derive(Clone, Copy, Default)]
pub struct EnvironmentSlot(Record);

#[derive(Clone, Copy, Default)]
enum Record {
    #[default]
    Vacant,
    Scope(Scope),
    Binding(Binding),
}

#[derive(Clone, Copy)]
struct Scope {
    outer: Option<EnvironmentId>,
    head: Option<BindingId>,
}

#[derive(Clone, Copy)]
struct Binding {
    previous: Option<BindingId>,
    name: StringId,
    kind: BindingKind,
    value: Option<Value>,
}
