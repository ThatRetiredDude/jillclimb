//! Resolve a super call in the enclosing constructor's function environment.
#![forbid(unsafe_code)]
#![no_std]

use core::pin::pin;

use bytecode::{FunctionId, FunctionKind, Instruction};
use call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use environment::{EnvironmentHost, EnvironmentId, Environments};
use functions::Invocation;
use heap::{Heap, HeapHost, ObjectKind};
use policy::{Budget, Fault};
use programs::{CodeId, ProgramHost, Programs};
use value::{ObjectId, PropertyKey, Value};

/// Verified bytecode can permit super in an arrow or direct eval. Only the
/// nearest function binding can supply the actual constructor and new.target.
pub struct Derived {
    scope: EnvironmentId,
    class: ObjectId,
    new_target: ObjectId,
    fields: u32,
}

impl Derived {
    pub fn resolve<H>(
        host: &H,
        budget: &mut Budget,
        heap: &Heap<H>,
        env: &Environments<H>,
        programs: &Programs<H>,
        scope: EnvironmentId,
    ) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost + ProgramHost,
    {
        let binding = env.this(host, budget, scope)?.ok_or(Fault::InvalidState)?;
        let class = binding.callee.ok_or(Fault::InvalidState)?;
        let new_target = binding.new_target.ok_or(Fault::InvalidState)?;
        let ObjectKind::Function {
            program, function, ..
        } = heap.kind(class)?
        else {
            return Err(Fault::InvalidState);
        };
        let code = programs.get(CodeId(program)).ok_or(Fault::InvalidState)?;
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
            scope,
            class,
            new_target,
            fields,
        })
    }

    /// Capture the constructor before evaluating any argument expressions.
    pub fn constructor<H>(&self, heap: &Heap<H>) -> Result<Value, Fault<H::Error>>
    where
        H: HeapHost,
    {
        Ok(heap
            .prototype(self.class)?
            .map_or(Value::Null, Value::Object))
    }

    pub const fn new_target(&self) -> ObjectId {
        self.new_target
    }

    /// A repeated super call still constructs its base. Only then does
    /// binding fail. An instance element failure leaves the receiver bound.
    pub async fn bind<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        env: &mut Environments<H>,
        object: ObjectId,
    ) -> Result<CallStep<Fields>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
    {
        heap.check_value(Value::Object(object))?;
        if !env.bind_receiver(host, budget, self.scope, self.class, object)? {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Reference)));
        }
        if !pin!(heap.add_instance_methods(host, budget, self.class, object)).await? {
            return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
        }
        let fields = Fields {
            class: self.class,
            object,
            next: 0,
            count: self.fields,
        };
        fields.resume(host, budget, heap, Ok(Value::Undefined))
    }
}

/// Keep only the instance, its defining class and remaining field positions
/// while a captured initializer runs on the guest stack.
#[derive(Clone, Copy, Debug)]
pub struct Fields {
    class: ObjectId,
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
        budget.check(host)?;
        if let Err(reason) = result {
            return Ok(CallStep::Complete(BuiltinStep::Throw(reason)));
        }
        if self.next == self.count {
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
        }
        let (target, args) = Self::at(host, budget, heap, self.class, self.object, self.next)?;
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
        let field = heap.class_field(host, budget, class, index)?;
        let key = match field.key {
            PropertyKey::String(id) => Value::String(id),
            PropertyKey::Symbol(id) => Value::Symbol(id),
        };
        let target = Invocation {
            callee: field.initializer,
            receiver: Value::Object(object),
            new_target: None,
            destination: None,
        };
        Ok((target, Arguments::One(key)))
    }
}
