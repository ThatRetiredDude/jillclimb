//! Guest function creation, parameter objects and instance field activation.
#![no_std]

use core::convert::Infallible;
use core::pin::pin;

use jillclimb_bytecode::{
    Function, FunctionId, FunctionKind, Instruction, Program, Register, Target,
};
use jillclimb_call::{ErrorKind, Source};
use jillclimb_cursor::{Cursor, FrameReturn, Receiver};
use jillclimb_derived::Fields;
use jillclimb_environment::EnvironmentAccess;
use jillclimb_functions::{Closure, Heritage};
use jillclimb_heap::{ClassField, FunctionHome, Heap, HeapHost, ObjectKind};
use jillclimb_lexical::Bindings;
use jillclimb_method::{Definition, FunctionName};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{ProgramHost, Programs};
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};
use jillclimb_vm_flow::{Input, Step};

pub enum FunctionAction {
    Closure(Register, FunctionId, Option<PropertyKey>, Option<Heritage>),
    Method(FunctionId, Definition),
    Initialize(FunctionId, ObjectId, Initializer),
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
        programs: &Programs<H>,
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error> + ProgramHost,
        B: AsRef<[u8]> + Sync,
    {
        let host = bindings.host;
        let heap = &mut *bindings.heap;
        let budget = &mut *bindings.budget;
        Ok(match self {
            Self::Closure(dst, function, key, heritage) => {
                // Verify the parent again. An imported instruction need not
                // have obtained its operands through PrepareHeritage.
                if let Some(Heritage::Constructor { parent, .. }) = heritage
                    && !jillclimb_constructors::is_constructor(
                        host, budget, heap, programs, parent,
                    )?
                {
                    return Ok(Step::Error(ErrorKind::Type));
                }
                let closure = capture(programs, budget, context, function)?;
                let name = if let Some(key) = key {
                    FunctionName::Inferred(key)
                } else if let Some(id) = closure.meta().name {
                    let program = programs.invocation(budget, heap, closure.code())?;
                    let text = pin!(jillclimb_lexical::intern_name(
                        host, budget, heap, &program, id
                    ))
                    .await?;
                    FunctionName::Fixed(Some(text))
                } else {
                    FunctionName::Fixed(None)
                };
                let id = pin!(jillclimb_method::create_function(
                    host, budget, heap, closure, name, heritage
                ))
                .await?;
                Step::Write(dst, Value::Object(id))
            }
            Self::Method(function, definition) => {
                let closure = capture(programs, budget, context, function)?;
                if pin!(definition.install(host, budget, heap, closure)).await? {
                    Step::Next
                } else {
                    Step::Error(ErrorKind::Type)
                }
            }
            Self::Initialize(function, class, initializer) => {
                let closure = capture(programs, budget, context, function)?;
                let program = programs.invocation(budget, heap, closure.code())?;
                pin!(initializer.attach(host, budget, heap, &program, closure, class)).await?
            }
            Self::RunField(index) => run_field(host, budget, heap, context, index)?,
            Self::Rest(dst, start) => {
                let id = pin!(jillclimb_functions::rest(host, budget, heap, args, start)).await?;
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
                if context.callee.is_none() || bindings.scope != context.current {
                    return Err(Fault::InvalidState);
                }
                context.check_parameters(bindings.env, separate)?;
                let object = pin!(jillclimb_arguments::create(
                    &mut bindings,
                    programs,
                    function,
                    args,
                    mapped.then_some(context.pc),
                ))
                .await?;
                Step::Write(dst, Value::Object(object))
            }
        })
    }
}

/// Capture the class itself as the home of static code. An instance
/// initializer has the original class prototype as its home.
pub enum Initializer {
    Instance(PropertyKey),
    Static(Register),
}

impl Initializer {
    async fn attach<H, B>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        program: &Program<B>,
        closure: Closure<'_>,
        object: ObjectId,
    ) -> Result<Step<Infallible>, Fault<H::Error>>
    where
        H: HeapHost,
        B: AsRef<[u8]>,
    {
        let ObjectKind::Function {
            program: code,
            environment,
            function,
            home: Some(home),
        } = heap.kind(object)?
        else {
            return Err(Fault::InvalidState);
        };
        if code != closure.code().0 || environment != closure.environment().index() {
            return Err(Fault::InvalidState);
        }
        let class = FunctionId(function);
        let instance = matches!(self, Self::Instance(_));
        let meta = initializer_meta(program, class, closure.function(), instance)
            .ok_or(Fault::InvalidState)?;
        let (slots, units) = Closure::capacity(meta.kind);
        let slots = slots
            .checked_add(usize::from(instance))
            .ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let initializer = closure.create_reserved(host, budget, &mut batch, None)?;
        match self {
            Self::Instance(key) => {
                batch.set_home(initializer, FunctionHome::Method(home))?;
                let field = ClassField {
                    class: object,
                    key,
                    initializer,
                };
                batch.commit_field(host, budget, field, |index| permits(program, class, index))?;
                Ok(Step::Next)
            }
            Self::Static(dst) => {
                batch.set_home(initializer, FunctionHome::Method(object))?;
                budget.check(host)?;
                batch.commit();
                Ok(Step::Write(dst, Value::Object(initializer)))
            }
        }
    }
}

/// Check constructability before observable lookup of the prototype.
/// The caller performs an ordinary property read, including guest getters.
pub fn prototype_key<H>(
    host: &H,
    budget: &mut Budget,
    heap: &Heap<H>,
    programs: &Programs<H>,
    parent: ObjectId,
) -> Result<Option<StringId>, Fault<H::Error>>
where
    H: HeapHost + ProgramHost,
{
    if !jillclimb_constructors::is_constructor(host, budget, heap, programs, parent)? {
        return Ok(None);
    }
    heap.find(host, budget, &b"prototype".map(u16::from))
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
    let FrameReturn::Construct(Receiver::Base(object), _) = context.returns else {
        return Err(Fault::InvalidState);
    };
    let (target, args) = Fields::at(host, budget, heap, class, object, index)?;
    Ok(Step::Call(target, Input::Native(Source::Values(args))))
}

fn capture<'a, H>(
    programs: &'a Programs<H>,
    budget: &Budget,
    context: &Cursor,
    function: FunctionId,
) -> Result<Closure<'a>, Fault<H::Error>>
where
    H: ProgramHost,
{
    Closure::capture(
        programs,
        budget,
        context.code.ok_or(Fault::InvalidState)?,
        function,
        context.current,
    )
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
    initializer_meta(program, class, initializer, true).is_some() && permits(program, class, index)
}

fn initializer_meta<B>(
    program: &Program<B>,
    class: FunctionId,
    initializer: FunctionId,
    instance: bool,
) -> Option<Function>
where
    B: AsRef<[u8]>,
{
    let meta = program.function(initializer)?;
    if !program.function(class)?.kind.is_class()
        || !(meta.kind == FunctionKind::Initializer || (!instance && meta.is_class_initializer()))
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
    if let Some(Instruction::DerivedStart { fields }) = program.instruction(region.start) {
        return index < fields;
    }
    let Some(at) = region.start.0.checked_add(index) else {
        return false;
    };
    at < region.end.0
        && matches!(program.instruction(Target(at)), Some(Instruction::RunField {index:ordinal}) if index == ordinal)
}
