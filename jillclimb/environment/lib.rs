//! Declarative environment records (ECMA-262 §9.1). Names are interned
//! string handles. Closures retain the environment, sharing its bindings.
#![no_std]
#![forbid(unsafe_code)]

use core::future::Future;
use core::num::NonZeroU32;

use policy::{Budget, Fault, Host, Resource};
use value::{ObjectId, StringId, Value};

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
                this: None,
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
        self.reserve_with(host, budget, additional, async |_| Ok(()))
            .await
    }

    /// Keep a replacement provisional across a related storage request.
    /// The callback must commit all its charges together on success and
    /// release pending storage on failure or drop.
    pub async fn reserve_with<F>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        additional: usize,
        prepare: F,
    ) -> Result<(), Fault<H::Error>>
    where
        F: AsyncFnOnce(&mut Budget) -> Result<(), Fault<H::Error>>,
    {
        budget.check(host)?;
        let count = self.len.checked_add(additional).ok_or(Fault::Overflow)?;
        if count <= self.capacity {
            return prepare(budget).await;
        }
        let bound = usize::try_from(u32::MAX).map_err(|_| Fault::Overflow)?;
        let count = budget.growth::<EnvironmentSlot, _>(self.capacity, count, bound)?;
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
        }
        let old_bytes = self
            .capacity
            .checked_mul(size_of::<EnvironmentSlot>())
            .ok_or(Fault::Overflow)?;
        prepare(&mut memory).await?;
        memory.release(Resource::MemoryBytes, old_bytes)?;
        self.slots = Some(slots);
        self.capacity = count;
        memory.keep();
        Ok(())
    }

    pub fn nest(&mut self, outer: EnvironmentId) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(outer, None)
    }

    pub fn nest_function(
        &mut self,
        outer: EnvironmentId,
        this: Value,
        new_target: Option<ObjectId>,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.push_scope(outer, Some(FunctionBinding { this, new_target }))
    }

    fn push_scope(
        &mut self,
        outer: EnvironmentId,
        this: Option<FunctionBinding>,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        self.scope(outer)?;
        let (index, len) = self.stage(Record::Scope(Scope {
            outer: Some(outer),
            this,
            head: None,
        }))?;
        self.len = len;
        Ok(EnvironmentId(index.get()))
    }

    /// Check a closure or snapshot index before using it as a scope.
    pub fn environment(&self, index: u32) -> Result<EnvironmentId, Fault<H::Error>> {
        let id = EnvironmentId(index);
        self.scope(id)?;
        Ok(id)
    }

    /// Arrows and blocks inherit both values. The global this is supplied
    /// by the realm when the entire chain is lexical.
    pub fn this(
        &self,
        host: &H,
        budget: &mut Budget,
        start: EnvironmentId,
    ) -> Result<Option<FunctionBinding>, Fault<H::Error>> {
        let mut next = Some(start);
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let scope = self.scope(id)?;
            if scope.this.is_some() {
                return Ok(scope.this);
            }
            next = scope.outer;
        }
        Ok(None)
    }

    /// `CreatePerIterationEnvironment` for an initialized for-let scope.
    /// The caller must also ensure this is inside the active frame.
    pub async fn clone_scope(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: EnvironmentId,
    ) -> Result<EnvironmentId, Fault<H::Error>> {
        let scope = *self.scope(id)?;
        let outer = scope.outer.ok_or(Fault::InvalidState)?;
        if scope.this.is_some() {
            return Err(Fault::InvalidState);
        }
        let mut count = 1usize;
        let mut next = scope.head;
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let b = self.binding(id)?;
            if b.kind != BindingKind::Mutable || b.value.is_none() {
                return Err(Fault::InvalidState);
            }
            next = b.previous;
            count = count.checked_add(1).ok_or(Fault::Overflow)?;
        }
        self.reserve(host, budget, count).await?;
        let saved = self.len;
        let sibling = self.nest(outer)?;
        let mut batch = self.declarations(sibling)?;
        batch.saved = saved;
        next = scope.head;
        while let Some(id) = next {
            budget.charge(host, Resource::Fuel, 1)?;
            let b = *batch.env.binding(id)?;
            batch.append(b.name, b.kind, b.value)?;
            next = b.previous;
        }
        batch.commit()?;
        Ok(sibling)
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
        self.find(host, budget, self.scope(id)?.head, name)
    }

    fn find(
        &self,
        host: &H,
        budget: &mut Budget,
        mut next: Option<BindingId>,
        name: StringId,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        budget.charge(host, Resource::Fuel, 1)?;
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
        let mut declarations = self.declarations(id)?;
        let binding = declarations
            .create(host, budget, name, kind, None)?
            .ok_or(Fault::InvalidState)?;
        declarations.commit()?;
        Ok(binding)
    }

    pub fn declarations(
        &mut self,
        id: EnvironmentId,
    ) -> Result<Declarations<'_, H>, Fault<H::Error>> {
        let head = self.scope(id)?.head;
        Ok(Declarations {
            scope: id,
            saved: self.len,
            head,
            env: self,
        })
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

/// Stage a scope's declarations before making any of them visible.
#[must_use]
pub struct Declarations<'a, H: EnvironmentHost> {
    scope: EnvironmentId,
    saved: usize,
    head: Option<BindingId>,
    env: &'a mut Environments<H>,
}

impl<H: EnvironmentHost> Declarations<'_, H> {
    pub fn contains(
        &self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
    ) -> Result<bool, Fault<H::Error>> {
        Ok(self.env.find(host, budget, self.head, name)?.is_some())
    }

    /// Return None on a duplicate. A staged ID may only be retained once
    /// the transaction commits.
    pub fn create(
        &mut self,
        host: &H,
        budget: &mut Budget,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<Option<BindingId>, Fault<H::Error>> {
        if self.contains(host, budget, name)? {
            return Ok(None);
        }
        if let BindingKind::Import(target) = kind
            && (value.is_some() || matches!(self.env.binding(target)?.kind, BindingKind::Import(_)))
        {
            return Err(Fault::InvalidState);
        }
        self.append(name, kind, value).map(Some)
    }

    fn append(
        &mut self,
        name: StringId,
        kind: BindingKind,
        value: Option<Value>,
    ) -> Result<BindingId, Fault<H::Error>> {
        let (index, len) = self.env.stage(Record::Binding(Binding {
            previous: self.head,
            name,
            kind,
            value,
        }))?;
        self.env.len = len;
        let id = BindingId(index);
        self.head = Some(id);
        Ok(id)
    }

    /// Publishing the global head cannot fail, so the VM can publish its
    /// global object properties immediately before these lexical bindings.
    pub fn commit(mut self) -> Result<(), Fault<H::Error>> {
        if self.scope == EnvironmentId::GLOBAL {
            self.env.global.head = self.head;
        } else {
            let Record::Scope(scope) = self.env.record_mut(self.scope.index())? else {
                return Err(Fault::InvalidState);
            };
            scope.head = self.head;
        }
        self.saved = self.env.len;
        Ok(())
    }
}

impl<H: EnvironmentHost> Drop for Declarations<'_, H> {
    fn drop(&mut self) {
        self.env.len = self.saved;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FunctionBinding {
    pub this: Value,
    pub new_target: Option<ObjectId>,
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
    this: Option<FunctionBinding>,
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
