//! Class decorator application and extra initializers using verified guest code.
#![no_std]
#![forbid(unsafe_code)]

use bytecode::{
    BinaryOp, CodeHost, Condition, Constant, ConstantId, Declaration, Function, FunctionId,
    FunctionKind, Instruction, MethodKind, Register, Target,
};
use lower_core::{Pass, Slot, Task};
use policy::Fault;

const FORWARD: Target = Target(u32::MAX);

/// The expression result, original name and saved (decorator, receiver)
/// pairs precede the class and its element registers. Until the last
/// initializer has run, the result register holds the initializer queue.
#[derive(Clone, Copy)]
pub struct Window {
    output: Register,
}

impl Window {
    pub const fn new(output: Register) -> Self {
        Self { output }
    }

    pub fn name<H, F>(self, pass: &mut Pass<'_, H, F>) -> Result<Register, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        pass.after(self.output)
    }

    pub fn first<H, F>(self, pass: &mut Pass<'_, H, F>) -> Result<Register, Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let name = self.name(pass)?;
        pass.after(name)
    }

    /// Apply the captured references from last to first. The helper's
    /// per-call environment gives each context an independent lifetime.
    pub fn apply<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        class: Register,
        scratch: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task> + Slot<Step>,
    {
        // U+0000 cannot be part of any guest binding identifier.
        let active = pass.string(core::iter::once(0))?;
        let add = pass.defer(Register(0), Step::Add(active))?;
        let function = pass.defer(Register(0), Step::Apply(active, add))?;
        let this = pass.after(scratch)?;
        let decorator = pass.after(this)?;
        let receiver = pass.after(decorator)?;
        let argument = pass.after(receiver)?;
        let name = pass.after(argument)?;
        let queue = pass.after(name)?;
        pass.emit(Instruction::Closure {
            dst: scratch,
            function,
        })?;
        pass.load(this, Constant::Undefined)?;
        let head = self.output;
        pass.emit(Instruction::NewObject { dst: head })?;
        text(pass, decorator, "next")?;
        pass.emit(Instruction::DefineProperty {
            object: head,
            key: decorator,
            value: this,
        })?;
        text(pass, decorator, "tail")?;
        pass.emit(Instruction::DefineProperty {
            object: head,
            key: decorator,
            value: head,
        })?;
        let src = self.name(pass)?;
        pass.emit(Instruction::Move { dst: name, src })?;
        pass.emit(Instruction::Move {
            dst: queue,
            src: head,
        })?;
        let first = self.first(pass)?;
        let mut record = class;
        while record != first {
            pass.charge(1)?;
            let base = Register(record.0.checked_sub(1).ok_or(Fault::InvalidState)?);
            record = Register(base.0.checked_sub(1).ok_or(Fault::InvalidState)?);
            pass.emit(Instruction::Move {
                dst: decorator,
                src: record,
            })?;
            pass.emit(Instruction::Move {
                dst: receiver,
                src: base,
            })?;
            pass.emit(Instruction::Move {
                dst: argument,
                src: class,
            })?;
            pass.emit(Instruction::Call {
                dst: class,
                callee: scratch,
                count: 5,
            })?;
        }
        Ok(())
    }

    /// After static initialization, call the saved initializers in insertion
    /// order with the final class as receiver and no arguments.
    pub fn finish<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        class: Register,
        scratch: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let receiver = pass.after(scratch)?;
        let next = pass.after(receiver)?;
        let value = pass.after(next)?;
        text(pass, next, "next")?;
        text(pass, value, "value")?;
        pass.emit(Instruction::Move {
            dst: receiver,
            src: class,
        })?;
        let node = self.output;
        let target = pass.current();
        pass.emit(Instruction::GetProperty {
            dst: node,
            object: node,
            key: next,
        })?;
        let end = pass.emit(Instruction::Branch {
            test: node,
            when: Condition::Nullish,
            target: FORWARD,
        })?;
        pass.emit(Instruction::GetProperty {
            dst: scratch,
            object: node,
            key: value,
        })?;
        pass.emit(Instruction::Call {
            dst: scratch,
            callee: scratch,
            count: 0,
        })?;
        pass.emit(Instruction::Jump { target })?;
        pass.patch(end, pass.current())?;
        pass.emit(Instruction::Move {
            dst: self.output,
            src: class,
        })?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Step {
    Apply(ConstantId, FunctionId),
    Add(ConstantId),
}

impl Step {
    pub fn resume<H, F>(
        self,
        pass: &mut Pass<'_, H, F>,
        dst: Register,
    ) -> Result<(), Fault<H::Error>>
    where
        H: CodeHost,
        F: Slot<Task>,
    {
        let entry = pass.current();
        let length = match self {
            Self::Apply(active, method) => {
                apply(pass, dst, active, method)?;
                5
            }
            Self::Add(active) => {
                add_initializer(pass, dst, active)?;
                1
            }
        };
        pass.emit(Instruction::Return { src: dst })?;
        pass.end_function(Function {
            kind: FunctionKind::Method,
            strict: true,
            entry,
            registers: 1,
            length,
            name: None,
            source_start: 0,
            source_end: 0,
        })
    }
}

/// The context never exposes its queue. Clearing the captured binding
/// on either completion also invalidates any saved addInitializer function.
fn apply<H, F>(
    pass: &mut Pass<'_, H, F>,
    dst: Register,
    active: ConstantId,
    function: FunctionId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let receiver = pass.after(dst)?;
    let class = pass.after(receiver)?;
    let context = pass.after(class)?;
    let key = pass.after(context)?;
    let value = pass.after(key)?;
    pass.emit(Instruction::Declare {
        name: active,
        kind: Declaration::Let,
    })?;
    pass.emit(Instruction::Argument { dst, index: 0 })?;
    pass.emit(Instruction::Argument {
        dst: receiver,
        index: 1,
    })?;
    pass.emit(Instruction::Argument {
        dst: class,
        index: 2,
    })?;
    pass.emit(Instruction::Argument {
        dst: value,
        index: 4,
    })?;
    pass.emit(Instruction::Initialize {
        name: active,
        src: value,
    })?;
    pass.emit(Instruction::NewObject { dst: context })?;
    text(pass, key, "kind")?;
    text(pass, value, "class")?;
    pass.emit(Instruction::DefineProperty {
        object: context,
        key,
        value,
    })?;
    text(pass, key, "name")?;
    pass.emit(Instruction::Argument {
        dst: value,
        index: 3,
    })?;
    pass.emit(Instruction::DefineProperty {
        object: context,
        key,
        value,
    })?;
    text(pass, key, "addInitializer")?;
    pass.emit(Instruction::DefineMethod {
        object: context,
        key,
        function,
        kind: MethodKind::ObjectMethod,
    })?;
    pass.load(value, Constant::Undefined)?;
    let finish = Instruction::StoreName {
        name: active,
        src: value,
        strict: true,
    };
    let handler = pass.emit(Instruction::Handler {
        dst: key,
        scopes: 0,
        target: FORWARD,
    })?;
    pass.emit(Instruction::Call {
        dst,
        callee: dst,
        count: 2,
    })?;
    let normal = pass.emit(Instruction::Jump { target: FORWARD })?;
    pass.patch(handler, pass.current())?;
    pass.emit(finish)?;
    pass.emit(Instruction::Throw { src: key })?;
    pass.patch(normal, pass.current())?;
    pass.emit(finish)?;
    pass.emit(Instruction::Binary {
        dst: key,
        left: dst,
        right: value,
        op: BinaryOp::StrictEqual,
    })?;
    let replacement = pass.emit(Instruction::Branch {
        test: key,
        when: Condition::Falsy,
        target: FORWARD,
    })?;
    pass.emit(Instruction::Return { src: class })?;
    pass.patch(replacement, pass.current())?;
    pass.emit(Instruction::RequireCallable { src: dst })?;
    Ok(())
}

/// Each link and the tail are own data properties of fresh objects. Neither
/// user-controlled array methods nor inherited prototype hooks participate.
fn add_initializer<H, F>(
    pass: &mut Pass<'_, H, F>,
    head: Register,
    active: ConstantId,
) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let value = pass.after(head)?;
    let key = pass.after(value)?;
    let node = pass.after(key)?;
    let tail = pass.after(node)?;
    let last = pass.after(tail)?;
    pass.emit(Instruction::LoadName {
        dst: head,
        name: active,
    })?;
    pass.emit(Instruction::RequireObject { src: head })?;
    pass.emit(Instruction::Argument {
        dst: value,
        index: 0,
    })?;
    pass.emit(Instruction::RequireCallable { src: value })?;
    text(pass, tail, "tail")?;
    pass.emit(Instruction::GetProperty {
        dst: last,
        object: head,
        key: tail,
    })?;
    pass.emit(Instruction::NewObject { dst: node })?;
    text(pass, key, "value")?;
    pass.emit(Instruction::DefineProperty {
        object: node,
        key,
        value,
    })?;
    text(pass, key, "next")?;
    pass.load(value, Constant::Undefined)?;
    pass.emit(Instruction::DefineProperty {
        object: node,
        key,
        value,
    })?;
    pass.emit(Instruction::DefineProperty {
        object: last,
        key,
        value: node,
    })?;
    pass.emit(Instruction::DefineProperty {
        object: head,
        key: tail,
        value: node,
    })?;
    pass.emit(Instruction::Move {
        dst: head,
        src: value,
    })?;
    Ok(())
}

fn text<H, F>(pass: &mut Pass<'_, H, F>, dst: Register, raw: &str) -> Result<(), Fault<H::Error>>
where
    H: CodeHost,
    F: Slot<Task>,
{
    let constant = pass.string(raw.encode_utf16())?;
    pass.emit(Instruction::LoadConstant { dst, constant })?;
    Ok(())
}
