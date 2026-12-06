//! Create guest functions, methods and parameter objects without entering guest code.
#![no_std]
#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::pin::pin;

use bytecode::{FunctionId, Instruction, Program, Register};
use call::ErrorKind;
use cursor::Cursor;
use environment::EnvironmentHost;
use functions::Closure;
use heap::HeapHost;
use lexical::Bindings;
use method::Definition;
use policy::Fault;
use value::{PropertyKey, Value};
use vm_flow::Step;

pub enum FunctionAction {
    Closure(Register, FunctionId, Option<PropertyKey>),
    Method(FunctionId, Definition),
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

fn capture<E>(context: &Cursor, function: FunctionId) -> Result<Closure, Fault<E>> {
    Ok(Closure {
        code: context.code.ok_or(Fault::InvalidState)?,
        function,
        environment: context.current,
    })
}
