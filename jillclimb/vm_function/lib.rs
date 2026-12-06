//! Guest function creation, parameter objects and instance field activation.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::pin::pin;

use bytecode::{Function, FunctionId, FunctionKind, Instruction, Program, Register, Target};
use call::{Arguments, ErrorKind, Source};
use cursor::Cursor;
use environment::EnvironmentHost;
use functions::{Closure, Invocation};
use heap::{ClassField, Heap, HeapHost, ObjectKind};
use lexical::Bindings;
use method::Definition;
use policy::{Budget, Fault};
use value::{ObjectId, PropertyKey, Value};
use vm_flow::{Input, Step};

pub enum FunctionAction {
    Closure(Register, FunctionId, Option<PropertyKey>),
    Method(FunctionId, Definition),
    Field(FunctionId, ObjectId, PropertyKey),
    RunField(u32),
    Rest(Register, u32),
    Arguments(Register, bool),
}

impl FunctionAction {
    pub async fn run<H, B>(
        self,
        mut bindings: Bindings<'_, H>,
        program: &Program<B>,
        context: &Cursor,
        args: &[Value],
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        Ok(match self {
            Self::Closure(dst, function, key) => {
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let closure = capture(context, function)?;
                let id = if let Some(key) = key {
                    pin!(method::create_named(host, budget, heap, closure, meta, key)).await?
                } else {
                    let name = if let Some(id) = meta.name {
                        Some(pin!(lexical::intern_name(host, budget, heap, program, id)).await?)
                    } else {
                        None
                    };
                    pin!(closure.create(host, budget, heap, meta, name)).await?
                };
                Step::Write(dst, Value::Object(id))
            }
            Self::Method(function, definition) => {
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                let closure = capture(context, function)?;
                if pin!(definition.install(host, budget, heap, closure, meta)).await? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Field(function, class, key) => {
                let closure = capture(context, function)?;
                let field = Field { class, key };
                pin!(field.attach(host, budget, heap, program, closure)).await?;
                Step::Next
            }
            Self::RunField(index) => run_field(host, budget, heap, context, index)?,
            Self::Rest(dst, start) => {
                let id = pin!(functions::rest(host, budget, heap, args, start)).await?;
                Step::Write(dst, Value::Object(id))
            }
            Self::Arguments(dst, mapped) => {
                let function = context.function.ok_or(Fault::InvalidState)?;
                let meta = program.function(function).ok_or(Fault::InvalidState)?;
                // Sloppy functions with parameter expressions start in a
                // separate parameter environment above the function scope.
                let separate = !meta.strict
                    && !mapped
                    && matches!(
                        program.instruction(meta.entry),
                        Some(Instruction::EnterScope)
                    );
                if bindings.scope != context.current {
                    return Err(Fault::InvalidState);
                }
                context.check_parameters(bindings.env, separate)?;
                let callee = context.callee.ok_or(Fault::InvalidState)?;
                let object = pin!(arguments::create(
                    &mut bindings,
                    program,
                    function,
                    callee,
                    args,
                    mapped,
                ))
                .await?;
                Step::Write(dst, Value::Object(object))
            }
        })
    }
}

struct Field {
    class: ObjectId,
    key: PropertyKey,
}

impl Field {
    /// A class only accepts fields from its own retained code and lexical
    /// scope, up to the length of its verified initialization prefix.
    async fn attach<H, B>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        program: &Program<B>,
        closure: Closure,
    ) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        let ObjectKind::Function {
            program: code,
            environment,
            function,
            home: Some(home),
        } = heap.kind(self.class)?
        else {
            return Err(Fault::InvalidState);
        };
        if code != closure.code.0 || environment != closure.environment.index() {
            return Err(Fault::InvalidState);
        }
        let class = FunctionId(function);
        let meta = field_meta(program, class, closure.function).ok_or(Fault::InvalidState)?;
        let (slots, units) = Closure::capacity(meta)?;
        let slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let initializer = closure.create_reserved(host, budget, &mut batch, meta, None)?;
        batch.set_home(initializer, home)?;
        let field = ClassField {
            class: self.class,
            key: self.key,
            initializer,
        };
        batch.commit_field(host, budget, field, |index| permits(program, class, index))
    }
}

/// Invoke the retained initializer as a guest activation on the new
/// receiver. It runs before parameter bindings and receives the saved key.
fn run_field<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    context: &Cursor,
    index: u32,
) -> Result<Step<Infallible>, Fault<H::Error>>
where
    H: HeapHost,
{
    let class = context.callee.ok_or(Fault::InvalidState)?;
    let object = context.construct.ok_or(Fault::InvalidState)?;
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
    Ok(Step::Call(
        target,
        Input::Native(Source::Values(Arguments::One(key))),
    ))
}

fn capture<E>(context: &Cursor, function: FunctionId) -> Result<Closure, Fault<E>> {
    Ok(Closure {
        code: context.code.ok_or(Fault::InvalidState)?,
        function,
        environment: context.current,
    })
}

/// Roles and ordinal must match the retained, verified program both at
/// initial attachment and before a staged realm can resume execution.
pub fn valid_field<B>(
    program: &Program<B>,
    class: FunctionId,
    initializer: FunctionId,
    index: u32,
) -> bool
where
    B: AsRef<[u8]>,
{
    field_meta(program, class, initializer).is_some() && permits(program, class, index)
}

fn field_meta<B>(
    program: &Program<B>,
    class: FunctionId,
    initializer: FunctionId,
) -> Option<Function>
where
    B: AsRef<[u8]>,
{
    let meta = program.function(initializer)?;
    if meta.kind != FunctionKind::Initializer
        || program.function(class)?.kind != FunctionKind::Class
    {
        return None;
    }
    Some(meta)
}

fn permits<B>(program: &Program<B>, class: FunctionId, index: u32) -> bool
where
    B: AsRef<[u8]>,
{
    let Some(region) = program.bounds(Some(class)) else {
        return false;
    };
    let Some(at) = region.start.0.checked_add(index) else {
        return false;
    };
    at < region.end.0
        && matches!(program.instruction(Target(at)), Some(Instruction::RunField {index:ordinal}) if index == ordinal)
}
