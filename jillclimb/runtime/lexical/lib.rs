//! Resolve decoded constant names against the running instance.
#![no_std]

use core::pin::pin;

use jillclimb_access::{Get, Set};
use jillclimb_bytecode::{
    Constant, ConstantId, Declaration, Goal, Instruction, Program, Target, Text,
};
use jillclimb_call::ErrorKind;
use jillclimb_environment::{
    Assignment, BindingId, BindingKind, EnvironmentHost, EnvironmentId, Environments,
};
use jillclimb_error_object::Diagnostic;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_value::{ExportId, ObjectId, PrivateId, PropertyKey, StringId, Value};

pub struct Bindings<'a, H: HeapHost + EnvironmentHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub env: &'a mut Environments<H>,
    pub scope: EnvironmentId,
}

impl<H: HeapHost + EnvironmentHost> Bindings<'_, H> {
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
        let mut end = start;
        let mut slots = 0usize;
        let mut units = 0usize;
        let mut bindings = 0usize;
        while let Instruction::Declare { name, kind } =
            program.instruction(end).ok_or(Fault::InvalidState)?
        {
            self.budget.charge(self.host, Resource::Fuel, 1)?;
            let Some(Constant::String(text)) = program.constant(name) else {
                return Err(Fault::InvalidState);
            };
            slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            units = units
                .checked_add(usize::try_from(text.len).map_err(|_| Fault::Overflow)?)
                .ok_or(Fault::Overflow)?;
            if global && variable(kind) {
                slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                bindings = bindings.checked_add(1).ok_or(Fault::Overflow)?;
            }
            end.0 = end.0.checked_add(1).ok_or(Fault::Overflow)?;
        }
        if start == end {
            return if eval.is_some() {
                Ok(Ok(end))
            } else {
                Err(Fault::InvalidState)
            };
        }
        pin!(
            self.env
                .reserve_with(self.host, self.budget, bindings, async |budget| {
                    pin!(self.heap.reserve(self.host, budget, slots, units)).await
                })
        )
        .await?;
        let mut declarations = if let Some(scope) = eval {
            self.env
                .eval_declarations(self.host, self.budget, self.scope, scope)?
        } else {
            self.env.declarations(self.scope)?
        };
        let mut properties = self.heap.batch().globals()?;
        let mut prohibited = false;
        // Check every lexical conflict before reporting an uncreatable
        // global. In a shared local scope deduplicate vars first.
        let split = global || destination != self.scope;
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
                let Some(Constant::String(text)) = program.constant(name) else {
                    return Err(Fault::InvalidState);
                };
                let units = program.text(text).ok_or(Fault::InvalidState)?;
                let name = properties.intern_iter(self.host, self.budget, units)?;
                if vars && split && declarations.variable_conflict(self.host, self.budget, name)? {
                    if kind == Declaration::LegacyVar {
                        continue;
                    }
                    return Ok(Err(ErrorKind::Syntax));
                }
                if vars && global {
                    let accepted = if kind == Declaration::GlobalFunction {
                        properties.stage_global_function(
                            self.host,
                            self.budget,
                            name,
                            eval.is_some(),
                        )?
                    } else if !matches!(kind, Declaration::LegacyVar | Declaration::Var) {
                        return Err(Fault::InvalidState);
                    } else if eval.is_some() {
                        properties.stage_eval_var(self.host, self.budget, name)?
                    } else {
                        properties.stage_global_var(self.host, self.budget, name)?
                    };
                    prohibited |= !accepted && kind != Declaration::LegacyVar;
                    continue;
                }
                if global_script {
                    let object = properties.intrinsic(Intrinsic::Global)?;
                    if properties
                        .own(self.host, self.budget, object, PropertyKey::String(name))?
                        .is_some_and(|p| !p.configurable)
                    {
                        return Ok(Err(ErrorKind::Syntax));
                    }
                }
                let mode = match kind {
                    Declaration::Var | Declaration::GlobalFunction | Declaration::LegacyVar
                        if eval.is_some() =>
                    {
                        BindingKind::EvalVar
                    }
                    Declaration::Var | Declaration::Let => BindingKind::Mutable,
                    Declaration::Const => BindingKind::Immutable,
                    Declaration::BodyVarCopy | Declaration::BodyVarShared => {
                        declarations.body_var(
                            self.host,
                            self.budget,
                            name,
                            kind == Declaration::BodyVarCopy,
                        )?;
                        continue;
                    }
                    Declaration::FunctionName if !global => BindingKind::FunctionName,
                    Declaration::PrivateName if !global && eval.is_none() => {
                        if declarations
                            .private(self.host, self.budget, name)?
                            .is_none()
                        {
                            return Ok(Err(ErrorKind::Syntax));
                        }
                        continue;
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
                if declarations
                    .create(self.host, self.budget, name, mode, value)?
                    .is_none()
                    && !vars
                {
                    return Ok(Err(ErrorKind::Syntax));
                }
            }
        }
        if prohibited {
            return Ok(Err(ErrorKind::Type));
        }
        declarations.commit_with(|| properties.commit(self.host, self.budget))?;
        Ok(Ok(end))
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
                let candidate = self.heap.string(key)?;
                if units.len() != candidate.len() {
                    return Ok(false);
                }
                for (a, b) in units.clone().zip(candidate) {
                    budget.charge(self.host, Resource::Fuel, 1)?;
                    if a != *b {
                        return Ok(false);
                    }
                }
                Ok(true)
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
                if self
                    .heap
                    .lookup(self.host, self.budget, object, PropertyKey::String(name))?
                    .is_some()
                {
                    return Ok(Candidate::With(r, object));
                }
            } else if self.env.own(self.host, self.budget, scope, name)?.is_some() {
                return Ok(Candidate::Done(r));
            }
            let Some(outer) = self.env.outer(scope)? else {
                let object = self.global_object(scope)?;
                let found = self
                    .heap
                    .lookup(self.host, self.budget, object, PropertyKey::String(name))?
                    .is_some();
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
            // Only the VM can run an unscopables getter.
            Candidate::With(..) => Err(Fault::Unsupported),
        }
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
    pin!(heap.reserve(host, budget, 1, units.len())).await?;
    heap.intern_iter(host, budget, units)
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
