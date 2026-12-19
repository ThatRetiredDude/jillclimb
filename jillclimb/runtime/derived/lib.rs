//! Resolve a super call in the enclosing constructor's function environment.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{FunctionId, FunctionKind, Instruction};
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_environment::{EnvironmentArena, EnvironmentId, ScopeBuffer};
use jillclimb_functions::Invocation;
use jillclimb_heap::{Heap, HeapHost, ObjectKind, PendingGetter};
use jillclimb_policy::{Budget, Fault};
use jillclimb_programs::{CodeId, ProgramHost, Programs};
use jillclimb_value::{ObjectId, Value};

/// Verified bytecode can permit super in an arrow or direct eval. Only the
/// nearest function binding can supply the actual constructor and new.target.
/// Keep both stores borrowed until the VM has used the resolved binding.
pub struct Derived<'a, H: HeapHost, S: ScopeBuffer> {
    heap: &'a mut Heap<H>,
    env: &'a mut EnvironmentArena<S, H::Error>,
    scope: EnvironmentId,
    class: ObjectId,
    new_target: ObjectId,
    fields: u32,
}

impl<'a, H: HeapHost, S: ScopeBuffer> Derived<'a, H, S> {
    pub fn resolve(
        host: &H,
        budget: &mut Budget,
        heap: &'a mut Heap<H>,
        env: &'a mut EnvironmentArena<S, H::Error>,
        programs: &Programs<H>,
        scope: EnvironmentId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: ProgramHost,
    {
        // Check the linked registry before spending fuel on the scope
        // walk. Identical constructor indices can name different fields.
        env.check_payer(budget)?;
        heap.check_payer(budget)?;
        heap.check_programs(programs.registry(budget)?)?;
        let binding = env.this(host, budget, scope)?.ok_or(Fault::InvalidState)?;
        let class = binding.callee.ok_or(Fault::InvalidState)?;
        let new_target = binding.new_target.ok_or(Fault::InvalidState)?;
        let ObjectKind::Function {
            program, function, ..
        } = heap.kind(class)?
        else {
            return Err(Fault::InvalidState);
        };
        let code = programs.borrowed(CodeId(program))?;
        let meta = code
            .function(FunctionId(function))
            .ok_or(Fault::InvalidState)?;
        if meta.kind != FunctionKind::DerivedClass {
            return Err(Fault::InvalidState);
        }
        let Some(Instruction::DerivedStart { fields }) = code.instruction(meta.entry) else {
            return Err(Fault::InvalidState);
        };
        budget.check(host)?;
        Ok(Self {
            heap,
            env,
            scope,
            class,
            new_target,
            fields,
        })
    }

    /// Capture the constructor before evaluating any argument expressions.
    pub fn constructor(&self) -> Result<Value, Fault<H::Error>> {
        Ok(self
            .heap
            .prototype(self.class)?
            .map_or(Value::Null, Value::Object))
    }

    pub const fn new_target(&self) -> ObjectId {
        self.new_target
    }

    /// A repeated super call still constructs its base. Only then does
    /// binding fail. An instance element failure leaves the receiver bound.
    pub async fn bind(
        self,
        host: &H,
        budget: &mut Budget,
        object: ObjectId,
    ) -> Result<CallStep<Fields>, Fault<H::Error>> {
        let heap = self.heap;
        heap.check_value(Value::Object(object))?;
        if !self
            .env
            .bind_receiver(host, budget, self.scope, self.class, object)?
        {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Reference)));
        }
        if !pin!(heap.add_instance_methods(host, budget, self.class, object)).await? {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        }
        if self.fields == 0 {
            budget.check(host)?;
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
        }
        let fields = Fields {
            class: heap.suspend_getter(self.class)?,
            object,
            next: 0,
            count: self.fields,
        };
        fields.resume(host, budget, heap, Ok(Value::Undefined))
    }
}

/// Keep only the instance, its defining class and remaining field positions
/// while a captured initializer runs on the guest stack.
/// Its execution needs the heap, so check the issuing heap again on reply.
#[derive(Clone, Copy, Debug)]
pub struct Fields {
    class: PendingGetter<ObjectId>,
    object: ObjectId,
    next: u32,
    count: u32,
}

impl Fields {
    pub fn resume<H>(
        mut self,
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        result: Result<Value, Value>,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost,
    {
        // The heap identity survives while the guest initializer runs.
        // A new budget cannot authorize its reply or finish a stopped chain.
        heap.check_payer(budget)?;
        let class = self.class.enter(heap)?;
        budget.check(host)?;
        if let Err(reason) = result {
            heap.check_value(reason)?;
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
        if self.next == self.count {
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
        }
        let (target, args) = Self::at(host, budget, heap, class, self.object, self.next)?;
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(CallStep::Call {
            callee: target.callee,
            receiver: target.receiver,
            args,
            resume: self,
        })
    }

    /// Base and derived classes pass the same captured key to each initializer.
    pub fn at<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        class: ObjectId,
        object: ObjectId,
        index: u32,
    ) -> Result<(Invocation, Arguments), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        let field = heap.class_field(host, budget, class, index)?;
        let key = field.key.value();
        let target = Invocation {
            callee: field.initializer,
            receiver: Value::Object(object),
            new_target: None,
            destination: None,
        };
        Ok((target, Arguments::One(key)))
    }
}
