//! Resolve decoded constant names against the running instance.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Set};
use jillclimb_bytecode::{
    Constant, ConstantId, Declaration, Goal, Instruction, Program, Target, Text,
};
use jillclimb_call::ErrorKind;
use jillclimb_environment::{
    Assignment, BindingId, BindingKind, Declarations, EnvironmentAccess, EnvironmentId,
    Environments, NameOperand, NameSource, ScopeBuffer,
};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{GlobalBatch, Heap, HeapHost};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Resource, Stop};
use jillclimb_value::{ExportId, ObjectId, PrivateId, PropertyKey, StringId, Value};

pub struct Bindings<'a, H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub env: &'a mut Environments<H>,
    pub scope: EnvironmentId,
}

impl<H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>> Bindings<'_, H> {
    fn global_object(&self, scope: EnvironmentId) -> Result<ObjectId, Fault<H::Error>> {
        self.heap
            .intrinsic_in(self.env.realm(scope)?, Intrinsic::Global)
    }

    /// Instantiate one verified declaration prologue before executing its
    /// body. Global declaration conflicts are runtime guest exceptions.
    pub fn instantiate<B>(
        &mut self,
        program: &Program<B>,
        start: Target,
    ) -> impl Future<Output = Result<Result<Target, ErrorKind>, Fault<H::Error>>>
    where
        B: AsRef<[u8]>,
    {
        self.instantiate_in(program, start, None)
    }

    /// ECMA-262 §19.2.1.4. The running eval has a fresh lexical scope.
    /// Strict eval keeps its variables there, while sloppy eval uses the
    /// caller's variable scope or the global object.
    pub fn instantiate_eval<B>(
        &mut self,
        program: &Program<B>,
        variable_scope: EnvironmentId,
    ) -> impl Future<Output = Result<Result<Target, ErrorKind>, Fault<H::Error>>>
    where
        B: AsRef<[u8]>,
    {
        self.instantiate_in(program, Target(0), Some(variable_scope))
    }

    async fn instantiate_in<B>(
        &mut self,
        program: &Program<B>,
        start: Target,
        eval: Option<EnvironmentId>,
    ) -> Result<Result<Target, ErrorKind>, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        self.budget.check(self.host)?;
        let destination = eval.unwrap_or(self.scope);
        let global = self.env.is_global(destination)?;
        let global_script = self.env.is_global(self.scope)?;
        if self.env.realm(self.scope)? != self.heap.realm() {
            return Err(Fault::InvalidState);
        }
        if eval.is_some()
            && (global_script
                || program.options().goal != Goal::Eval
                || program.options().strict && destination != self.scope)
        {
            return Err(Fault::InvalidState);
        }
        let size = match Prologue::measure(self.host, self.budget, program, start, global) {
            Ok(size) => size,
            Err(stop) => return Err(stop.fault()),
        };
        if start == size.end {
            return if eval.is_some() {
                Ok(Ok(start))
            } else {
                Err(Fault::InvalidState)
            };
        }
        pin!(
            self.env
                .reserve_with(self.host, self.budget, size.bindings, async |budget| {
                    pin!(self.heap.reserve(self.host, budget, size.slots, size.units)).await
                })
        )
        .await?;
        let (declarations, origin) = if let Some(scope) = eval {
            let declarations =
                self.env
                    .eval_declarations(self.host, self.budget, self.scope, scope)?;
            (declarations, Origin::Eval)
        } else {
            let origin = if global_script {
                Origin::GlobalScript
            } else {
                Origin::Local
            };
            (self.env.declarations(self.scope)?, origin)
        };
        DeclarationBatch {
            host: self.host,
            budget: self.budget,
            properties: self.heap.batch().globals()?,
            declarations,
            global,
            origin,
        }
        .publish(program, start, size.end, destination != self.scope)
    }

    pub fn initialize(&mut self, name: StringId, value: Value) -> Result<(), Fault<H::Error>> {
        let id = self
            .env
            .own(self.host, self.budget, self.scope, name)?
            .ok_or(Fault::InvalidState)?;
        if let Some(export) = self.export(id)? {
            if self.heap.export(export)?.is_some() {
                return Err(Fault::InvalidState);
            }
            return self.heap.set_export(self.host, self.budget, export, value);
        }
        self.env.initialize(self.host, self.budget, id, value)
    }

    /// Private operations bypass property and identifier lookup entirely.
    pub fn private(&mut self, name: StringId) -> Result<PrivateId, Fault<H::Error>> {
        self.env
            .resolve_private(self.host, self.budget, self.scope, name)?
            .ok_or(Fault::InvalidState)
    }

    /// Reuse a nearby declaration or own global key with identical text.
    /// The caller still resolves the reference on every access.
    pub async fn operand_name<B>(
        &mut self,
        program: &Program<B>,
        name: ConstantId,
    ) -> Result<StringId, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        Ok(pin!(self.operand(program, name)).await?.name())
    }

    /// Return a name and, when the spelling probe itself read an
    /// initialized direct local, its value for an immediate read.
    pub async fn operand<B>(
        &mut self,
        program: &Program<B>,
        name: ConstantId,
    ) -> Result<NameOperand, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let Some(Constant::String(text)) = program.constant(name) else {
            return Err(Fault::InvalidState);
        };
        let Some(mut units) = program.text(text) else {
            return Err(Fault::InvalidState);
        };
        if units.len() == 1 {
            let Some(unit) = units.next() else {
                return Err(Fault::InvalidState);
            };
            let id = self.heap.intern(self.host, self.budget, &[unit])?;
            return Ok(NameOperand::spelling(id));
        }
        // Staging a duplicate clears and then writes each UTF-16 unit.
        let Some(staging) = units.len().checked_mul(2) else {
            return Err(Fault::Overflow);
        };
        let matches = |budget: &mut Budget, candidate: &[u16]| {
            matches_operand(units.clone(), candidate, || {
                budget.spend(self.host, Resource::Fuel, 1)
            })
        };
        match self.env.nearby_name(
            self.host,
            self.budget,
            self.scope,
            staging,
            |budget, key| matches(budget, self.heap.string(key)?).map_err(Stop::fault),
        )? {
            NameSource::Declared(operand) => return Ok(operand),
            NameSource::Global { realm, fallback } => {
                if let Some(id) = self.heap.nearby_global_name(
                    self.host,
                    self.budget,
                    realm,
                    fallback,
                    matches,
                )? {
                    return Ok(NameOperand::spelling(id));
                }
            }
            NameSource::Unknown => {}
        }
        let id = pin!(intern_units(self.host, self.budget, self.heap, units)).await?;
        Ok(NameOperand::spelling(id))
    }

    /// A private operand can only name an existing declaration. Reading
    /// it never adds a guest string, property, or environment record.
    pub fn private_operand<B>(
        &mut self,
        program: &Program<B>,
        name: ConstantId,
    ) -> Result<PrivateId, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let Some(Constant::String(text)) = program.constant(name) else {
            return Err(Fault::InvalidState);
        };
        let units = program.text(text).ok_or(Fault::InvalidState)?;
        self.env
            .resolve_private_by(self.host, self.budget, self.scope, |budget, key| {
                matches_operand(units.clone(), self.heap.string(key)?, || {
                    budget.spend(self.host, Resource::Fuel, 1)
                })
                .map_err(Stop::fault)
            })?
            .ok_or(Fault::InvalidState)
    }

    /// Decode a private VM slot. A stale or unrelated scope cannot serve
    /// as a base, even if the numerical identifier is in range.
    pub fn reference(
        &mut self,
        name: StringId,
        index: Option<u32>,
    ) -> Result<Reference, Fault<H::Error>> {
        self.heap.string(name)?;
        self.budget.check(self.host)?;
        let target = if let Some(index) = index {
            let id = self.env.environment(index)?;
            self.check_ancestor(id)?;
            if !self.env.is_global(id)?
                && self.env.with_object(id)?.is_none()
                && !self.env.known_binding(self.host, self.budget, id, name)?
            {
                return Err(Fault::InvalidState);
            }
            Some(id)
        } else {
            None
        };
        Ok(Reference { name, target })
    }

    fn check_ancestor(&mut self, target: EnvironmentId) -> Result<(), Fault<H::Error>> {
        let mut scope = self.scope;
        while scope != target {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            scope = self.env.outer(scope)?.ok_or(Fault::InvalidState)?;
        }
        Ok(())
    }

    /// Stop at a matching with-object so the VM can evaluate
    /// Symbol.unscopables. If blocked, resume at its outer environment.
    pub fn resolve_from(
        &mut self,
        start: EnvironmentId,
        name: StringId,
    ) -> Result<Candidate, Fault<H::Error>> {
        self.heap.string(name)?;
        self.check_ancestor(start)?;
        let mut scope = start;
        loop {
            let r = Reference {
                name,
                target: Some(scope),
            };
            if let Some(object) = self.env.with_object(scope)? {
                // A proxy in the chain can report any name. Defer its
                // HasProperty trap and exotic presence checks to the VM.
                let key = PropertyKey::String(name);
                let found =
                    jillclimb_access::select(self.host, self.budget, self.heap, object, key)?;
                if !matches!(found, jillclimb_access::Selection::Absent) {
                    return Ok(Candidate::With(r, object));
                }
            } else if self.env.own(self.host, self.budget, scope, name)?.is_some() {
                return Ok(Candidate::Done(r));
            }
            let Some(outer) = self.env.outer(scope)? else {
                let object = self.global_object(scope)?;
                let found = match jillclimb_access::select(
                    self.host,
                    self.budget,
                    self.heap,
                    object,
                    PropertyKey::String(name),
                )? {
                    jillclimb_access::Selection::Absent => false,
                    jillclimb_access::Selection::Own(_) => true,
                    jillclimb_access::Selection::Proxy(_)
                    | jillclimb_access::Selection::Indexed(..)
                    | jillclimb_access::Selection::Namespace(_) => {
                        return Ok(Candidate::Global(r, object));
                    }
                };
                return Ok(Candidate::Done(Reference {
                    name,
                    target: found.then_some(scope),
                }));
            };
            scope = outer;
        }
    }

    fn resolve(&mut self, name: StringId) -> Result<Reference, Fault<H::Error>> {
        match self.resolve_from(self.scope, name)? {
            Candidate::Done(r) => Ok(r),
            // Only the VM can run a proxy trap or an unscopables getter.
            Candidate::With(..) | Candidate::Global(..) => Err(Fault::Unsupported),
        }
    }

    /// Object environment operations can invoke guest code. A global
    /// lexical binding takes precedence over the realm's object record.
    pub fn object_environment(
        &mut self,
        reference: Reference,
    ) -> Result<Option<ObjectId>, Fault<H::Error>> {
        let Some(scope) = reference.target else {
            return Ok(None);
        };
        if self.env.is_global(scope)?
            && self
                .env
                .own(self.host, self.budget, scope, reference.name)?
                .is_none()
        {
            return self.global_object(scope).map(Some);
        }
        self.env.with_object(scope)
    }

    pub fn global(&self) -> Result<ObjectId, Fault<H::Error>> {
        self.global_object(self.scope)
    }

    /// Only an object environment introduced by with supplies a receiver
    /// to a plain identifier call.
    pub fn with_base(&mut self, reference: Reference) -> Result<Value, Fault<H::Error>> {
        self.budget.check(self.host)?;
        if let Some(target) = reference.target
            && let Some(id) = self.env.with_object(target)?
        {
            Ok(Value::Object(id))
        } else {
            Ok(Value::Undefined)
        }
    }

    /// Recheck the name in its original environment. A binding or
    /// property can change while the right-hand side is evaluated.
    fn location(&mut self, reference: Reference) -> Result<Location, Fault<H::Error>> {
        self.budget.check(self.host)?;
        let Some(target) = reference.target else {
            return Ok(Location::Unresolvable);
        };
        if let Some(object) = self.env.with_object(target)? {
            return Ok(Location::Object(object));
        }
        if let Some(binding) = self
            .env
            .own(self.host, self.budget, target, reference.name)?
        {
            return Ok(Location::Binding(binding));
        }
        Ok(if self.env.is_global(target)? {
            Location::Object(self.global_object(target)?)
        } else {
            Location::Deleted(target)
        })
    }

    pub fn load(&mut self, name: StringId, allow_missing: bool) -> Result<Access, Fault<H::Error>> {
        let r = self.resolve(name)?;
        self.get_resolved(r, false, allow_missing)
    }

    /// Only typeof tolerates an unresolvable name. A binding awaiting
    /// initialization throws even in that context.
    pub fn get_resolved(
        &mut self,
        reference: Reference,
        strict: bool,
        allow_missing: bool,
    ) -> Result<Access, Fault<H::Error>> {
        let receiver = match self.location(reference)? {
            Location::Unresolvable if allow_missing => return Ok(Access::Value(Value::Undefined)),
            Location::Unresolvable | Location::Deleted(_) => {
                return Ok(Access::Error(ErrorKind::Reference));
            }
            Location::Binding(binding) => {
                return Ok(match self.read_binding(binding)? {
                    Some(value) => Access::Value(value),
                    None => Access::Error(ErrorKind::Reference),
                });
            }
            Location::Object(receiver) => receiver,
        };
        let key = PropertyKey::String(reference.name);
        Ok(
            match jillclimb_access::lookup(self.host, self.budget, self.heap, receiver, key)? {
                Some(Get::Value(value)) => Access::Value(value),
                Some(Get::Getter(function)) => Access::Call { function, receiver },
                None if strict => Access::Error(ErrorKind::Reference),
                None => Access::Value(Value::Undefined),
            },
        )
    }

    fn export(&self, binding: BindingId) -> Result<Option<ExportId>, Fault<H::Error>> {
        let cell = self.env.export(binding)?;
        if let Some(id) = cell
            && self.heap.export_owner(id)? != binding.index()
        {
            return Err(Fault::InvalidState);
        }
        Ok(cell)
    }

    fn read_binding(&self, binding: BindingId) -> Result<Option<Value>, Fault<H::Error>> {
        if let Some(id) = self.env.parameter(binding)? {
            return Ok(Some(self.heap.parameter(id)?));
        }
        let direct = if let BindingKind::Import(target) = self.env.binding_kind(binding)? {
            target
        } else {
            binding
        };
        if let Some(id) = self.export(direct)? {
            self.heap.export(id)
        } else {
            self.env.get(direct)
        }
    }

    fn write_binding(
        &mut self,
        binding: BindingId,
        value: Value,
        strict: bool,
    ) -> Result<Assignment, Fault<H::Error>> {
        if let Some(id) = self.env.parameter(binding)? {
            self.heap.set_parameter(self.host, self.budget, id, value)?;
            return Ok(Assignment::Done);
        }
        // Imports are immutable even while their target is uninitialized.
        // Only the direct binding can authorize a write to the live cell.
        if let Some(id) = self.export(binding)? {
            if self.heap.export(id)?.is_none() {
                return Ok(Assignment::Uninitialized);
            }
            if self.env.binding_kind(binding)? != BindingKind::Mutable {
                return Ok(Assignment::Immutable);
            }
            self.heap.set_export(self.host, self.budget, id, value)?;
            return Ok(Assignment::Done);
        }
        self.env.set(self.host, self.budget, binding, value, strict)
    }

    pub async fn store(
        &mut self,
        name: StringId,
        value: Value,
        strict: bool,
    ) -> Result<Access, Fault<H::Error>> {
        let r = self.resolve(name)?;
        pin!(self.put_resolved(r, value, strict)).await
    }

    pub async fn put_resolved(
        &mut self,
        reference: Reference,
        value: Value,
        strict: bool,
    ) -> Result<Access, Fault<H::Error>> {
        let name = reference.name;
        let receiver = match self.location(reference)? {
            Location::Unresolvable | Location::Deleted(_) if strict => {
                return Ok(Access::Error(ErrorKind::Reference));
            }
            Location::Unresolvable => self.global_object(self.scope)?,
            Location::Deleted(scope) => {
                // SetMutableBinding can recreate a deleted local variable.
                pin!(self.env.reserve(self.host, self.budget, 1)).await?;
                let mut group = self.env.declarations(scope)?;
                group
                    .create(
                        self.host,
                        self.budget,
                        name,
                        BindingKind::EvalVar,
                        Some(value),
                    )?
                    .ok_or(Fault::InvalidState)?;
                group.commit(self.host, self.budget)?;
                return Ok(Access::Value(value));
            }
            Location::Binding(binding) => {
                return Ok(match self.write_binding(binding, value, strict)? {
                    Assignment::Done => Access::Value(value),
                    Assignment::Uninitialized => Access::Error(ErrorKind::Reference),
                    Assignment::Immutable => {
                        let issue = Diagnostic::Type("Attempted to assign to readonly property.");
                        let id = pin!(issue.create(self.host, self.budget, self.heap)).await?;
                        Access::Throw(Value::Object(id))
                    }
                });
            }
            Location::Object(receiver) => receiver,
        };
        let key = PropertyKey::String(name);
        if strict
            && self
                .heap
                .lookup(self.host, self.budget, receiver, key)?
                .is_none()
        {
            return Ok(Access::Error(ErrorKind::Reference));
        }
        let accepted = match jillclimb_access::prepare_set(
            self.host,
            self.budget,
            self.heap,
            receiver,
            key,
            value,
            Value::Object(receiver),
        )? {
            Set::Reject => false,
            Set::Setter(function) => return Ok(Access::Call { function, receiver }),
            Set::Define {
                object,
                descriptor,
                create,
            } => {
                if create {
                    pin!(self.heap.reserve(self.host, self.budget, 1, 0)).await?;
                }
                self.heap
                    .define(self.host, self.budget, object, key, descriptor)?
            }
        };
        Ok(if strict && !accepted {
            Access::Error(ErrorKind::Type)
        } else {
            Access::Value(value)
        })
    }

    /// Project a sloppy block function onto the variable environment.
    /// Eval also checks for shadowing between its base and destination.
    pub async fn store_block_function(
        &mut self,
        base: EnvironmentId,
        name: StringId,
        value: Value,
    ) -> Result<Access, Fault<H::Error>> {
        let nested_eval = base.index() > self.scope.index();
        let from = if nested_eval { base } else { self.scope };
        if self
            .env
            .eval_conflict(self.host, self.budget, from, self.scope, name)?
        {
            return Ok(Access::Value(value));
        }
        if self.env.is_global(self.scope)? {
            let global = self.global_object(self.scope)?;
            // TODO(anp) retain the initial eligibility decision on the
            // activation when a configurable global can be deleted.
            if !self.heap.extensible(global)?
                && self
                    .heap
                    .own(self.host, self.budget, global, PropertyKey::String(name))?
                    .is_none()
            {
                return Ok(Access::Value(value));
            }
        }
        let r = Reference {
            name,
            target: Some(self.scope),
        };
        pin!(self.put_resolved(r, value, false)).await
    }

    /// Sloppy identifier deletion. Lexical bindings are non-deletable.
    pub fn delete(&mut self, name: StringId) -> Result<bool, Fault<H::Error>> {
        let r = self.resolve(name)?;
        self.delete_resolved(r)
    }

    pub fn delete_resolved(&mut self, reference: Reference) -> Result<bool, Fault<H::Error>> {
        match self.location(reference)? {
            Location::Unresolvable | Location::Deleted(_) => Ok(true),
            Location::Binding(binding) => self.env.delete(self.host, self.budget, binding),
            Location::Object(receiver) => self.heap.delete(
                self.host,
                self.budget,
                receiver,
                PropertyKey::String(reference.name),
            ),
        }
    }
}

/// Extents for one reservation. Publication rereads every declaration.
struct Prologue {
    end: Target,
    slots: usize,
    units: usize,
    bindings: usize,
}

impl Prologue {
    fn measure<B>(
        cancel: &impl Cancellation,
        budget: &mut Budget,
        program: &Program<B>,
        start: Target,
        global: bool,
    ) -> Result<Self, Stop>
    where
        B: AsRef<[u8]>,
    {
        let mut end = start;
        let mut slots = 0usize;
        let mut units = 0usize;
        let mut bindings = 0usize;
        while let Instruction::Declare { name, kind } =
            program.instruction(end).ok_or(Stop::InvalidState)?
        {
            budget.spend(cancel, Resource::Fuel, 1)?;
            let Some(Constant::String(text)) = program.constant(name) else {
                return Err(Stop::InvalidState);
            };
            slots = slots.checked_add(1).ok_or(Stop::Overflow)?;
            units = units
                .checked_add(usize::try_from(text.len).map_err(|_| Stop::Overflow)?)
                .ok_or(Stop::Overflow)?;
            if global && variable(kind) {
                slots = slots.checked_add(1).ok_or(Stop::Overflow)?;
            } else {
                bindings = bindings.checked_add(1).ok_or(Stop::Overflow)?;
            }
            end.0 = end.0.checked_add(1).ok_or(Stop::Overflow)?;
        }
        Ok(Self {
            end,
            slots,
            units,
            bindings,
        })
    }
}

/// The property and binding batches commit together or roll back on drop.
struct DeclarationBatch<'a, H: HeapHost, S> {
    host: &'a H,
    budget: &'a mut Budget,
    properties: GlobalBatch<'a, H>,
    declarations: Declarations<'a, S, H::Error>,
    global: bool,
    origin: Origin,
}

impl<H: HeapHost, S: ScopeBuffer> DeclarationBatch<'_, H, S> {
    fn publish<B>(
        mut self,
        program: &Program<B>,
        start: Target,
        end: Target,
        outer: bool,
    ) -> Result<Result<Target, ErrorKind>, Fault<H::Error>>
    where
        B: AsRef<[u8]>,
    {
        let mut prohibited = false;
        // Check every lexical conflict before reporting an uncreatable
        // global. In a shared local scope deduplicate vars first.
        let split = self.global || outer;
        for vars in [!split, split] {
            for pc in start.0..end.0 {
                self.budget.charge(self.host, Resource::Fuel, 1)?;
                let Some(Instruction::Declare { name, kind }) = program.instruction(Target(pc))
                else {
                    return Err(Fault::InvalidState);
                };
                if vars != variable(kind) {
                    continue;
                }
                let name = intern_declaration(
                    self.host,
                    self.budget,
                    &mut self.properties,
                    program,
                    name,
                )?;
                if vars
                    && split
                    && self
                        .declarations
                        .variable_conflict(self.host, self.budget, name)?
                {
                    if kind == Declaration::LegacyVar {
                        continue;
                    }
                    return Ok(Err(ErrorKind::Syntax));
                }
                if vars && self.global {
                    let accepted = self.global_variable(name, kind)?;
                    prohibited |= !accepted && kind != Declaration::LegacyVar;
                } else if !self.binding(name, kind, vars)? {
                    return Ok(Err(ErrorKind::Syntax));
                }
            }
        }
        if prohibited {
            return Ok(Err(ErrorKind::Type));
        }
        self.declarations
            .commit_with(|| self.properties.commit(self.host, self.budget))?;
        Ok(Ok(end))
    }

    fn global_variable(
        &mut self,
        name: StringId,
        kind: Declaration,
    ) -> Result<bool, Fault<H::Error>> {
        if kind == Declaration::GlobalFunction {
            self.properties.stage_global_function(
                self.host,
                self.budget,
                name,
                self.origin == Origin::Eval,
            )
        } else if !matches!(kind, Declaration::LegacyVar | Declaration::Var) {
            Err(Fault::InvalidState)
        } else if self.origin == Origin::Eval {
            self.properties.stage_eval_var(self.host, self.budget, name)
        } else {
            self.properties
                .stage_global_var(self.host, self.budget, name)
        }
    }

    fn binding(
        &mut self,
        name: StringId,
        kind: Declaration,
        vars: bool,
    ) -> Result<bool, Fault<H::Error>> {
        if self.origin == Origin::GlobalScript {
            let object = self.properties.intrinsic(Intrinsic::Global)?;
            if self
                .properties
                .own(self.host, self.budget, object, PropertyKey::String(name))?
                .is_some_and(|p| !p.configurable)
            {
                return Ok(false);
            }
        }
        let mode = match kind {
            Declaration::Var | Declaration::GlobalFunction | Declaration::LegacyVar
                if self.origin == Origin::Eval =>
            {
                BindingKind::EvalVar
            }
            Declaration::Var | Declaration::Let => BindingKind::Mutable,
            Declaration::Const => BindingKind::Immutable,
            Declaration::BodyVarCopy | Declaration::BodyVarShared => {
                self.declarations.body_var(
                    self.host,
                    self.budget,
                    name,
                    kind == Declaration::BodyVarCopy,
                )?;
                return Ok(true);
            }
            Declaration::FunctionName if !self.global => BindingKind::FunctionName,
            Declaration::PrivateName if !self.global && self.origin != Origin::Eval => {
                return Ok(self
                    .declarations
                    .private(self.host, self.budget, name)?
                    .is_some());
            }
            Declaration::GlobalFunction
            | Declaration::LegacyVar
            | Declaration::FunctionName
            | Declaration::PrivateName => {
                return Err(Fault::InvalidState);
            }
            _ => return Err(Fault::Unsupported),
        };
        let value = vars.then_some(Value::Undefined);
        let id = self
            .declarations
            .create(self.host, self.budget, name, mode, value)?;
        Ok(id.is_some() || vars)
    }
}

/// Eval has its own lexical scope even when its variables are global.
#[derive(Eq, PartialEq)]
enum Origin {
    GlobalScript,
    Local,
    Eval,
}

/// ECMA-262 name reference. A missing base remains unresolvable even if
/// evaluating the right-hand side subsequently introduces that name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reference {
    name: StringId,
    target: Option<EnvironmentId>,
}

impl Reference {
    pub const fn name(self) -> StringId {
        self.name
    }
    pub const fn target(self) -> Option<EnvironmentId> {
        self.target
    }
}

/// A with candidate must pass the Symbol.unscopables check before use.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Candidate {
    Done(Reference),
    With(Reference, ObjectId),
    Global(Reference, ObjectId),
}

enum Location {
    Unresolvable,
    Deleted(EnvironmentId),
    Binding(BindingId),
    Object(ObjectId),
}

/// A getter or setter runs on the explicit VM stack with the binding
/// object as receiver. The setter receives the assigned value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Access {
    Value(Value),
    Error(ErrorKind),
    Throw(Value),
    Call {
        function: ObjectId,
        receiver: ObjectId,
    },
}

// The declaration batch already reserved space for misses. Repeated
// activations can reuse a spelling without writing to the unpublished tail.
fn intern_declaration<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    name: ConstantId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    let Some(Constant::String(text)) = program.constant(name) else {
        return Err(Fault::InvalidState);
    };
    let Some(literal) = program.literal(text) else {
        return Err(Fault::InvalidState);
    };
    heap.intern_literal(host, budget, literal)
        .map_err(Fault::widen)
}

pub async fn intern_text<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    text: Text,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    let units = program.text(text).ok_or(Fault::InvalidState)?;
    pin!(intern_units(host, budget, heap, units)).await
}

pub async fn intern_name<H, B>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    program: &Program<B>,
    name: ConstantId,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
    B: AsRef<[u8]>,
{
    let Some(Constant::String(text)) = program.constant(name) else {
        return Err(Fault::InvalidState);
    };
    pin!(intern_text(host, budget, heap, program, text)).await
}

async fn intern_units<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    units: impl ExactSizeIterator<Item = u16> + Clone + Send,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    if let Err(stop) = budget.poll(host) {
        return Err(stop.fault());
    }
    match heap.strings()?.find_iter(host, budget, units.clone()) {
        Ok(Some(id)) => return Ok(id),
        Ok(None) => (),
        Err(error) => return Err(error.widen()),
    }
    // A reservation may change the backing storage. Use the normal checked
    // insertion path and never retain the old index across suspension.
    pin!(heap.reserve(host, budget, 1, units.len())).await?;
    heap.intern_iter(host, budget, units)
}

fn matches_operand(
    mut units: impl ExactSizeIterator<Item = u16> + DoubleEndedIterator,
    candidate: &[u16],
    mut work: impl FnMut() -> Result<(), Stop>,
) -> Result<bool, Stop> {
    if units.len() != candidate.len() {
        return Ok(false);
    }
    // Compare the last unit first, so names with a shared prefix can
    // differ without traversing that prefix on every candidate.
    let Some((last, rest)) = candidate.split_last() else {
        return Ok(true);
    };
    work()?;
    if units.next_back() != Some(*last) {
        return Ok(false);
    }
    for &expected in rest {
        work()?;
        if units.next() != Some(expected) {
            return Ok(false);
        }
    }
    Ok(true)
}

const fn variable(kind: Declaration) -> bool {
    matches!(
        kind,
        Declaration::Var
            | Declaration::BodyVarCopy
            | Declaration::BodyVarShared
            | Declaration::LegacyVar
            | Declaration::GlobalFunction
    )
}
