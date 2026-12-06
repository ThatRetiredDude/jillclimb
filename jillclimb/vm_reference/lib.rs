//! Resolve guest bindings and properties against realm-local state.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{ConstantId, Program, Register, UnaryOp};
use environment::{EnvironmentHost, EnvironmentId};
use heap::{Heap, HeapHost};
use lexical::{Access, Bindings};
use policy::{Budget, Fault};
use value::Value;
use vm_flow::Step;

pub enum Name {
    Read(Register),
    Typeof(Register),
    Initialize(Value),
    Store(Value, bool),
    StoreBlockFunction(EnvironmentId, Value),
    Delete(Register),
}

impl Name {
    pub async fn run<H, B>(
        self,
        bindings: &mut Bindings<'_, H>,
        program: &Program<B>,
        id: ConstantId,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
        B: AsRef<[u8]>,
    {
        let name = lexical::intern_name(bindings.host, bindings.budget, bindings.heap, program, id)
            .await?;
        let (access, dst) = match self {
            Self::Read(dst) => (bindings.load(name, false)?, Some(dst)),
            Self::Typeof(dst) => (bindings.load(name, true)?, Some(dst)),
            Self::Initialize(value) => {
                bindings.initialize(name, value)?;
                return Ok(Step::Next);
            }
            Self::Store(value, strict) => (bindings.store(name, value, strict).await?, None),
            Self::StoreBlockFunction(base, value) => (
                pin!(bindings.store_block_function(base, name, value)).await?,
                None,
            ),
            Self::Delete(dst) => {
                return Ok(Step::Write(dst, Value::Boolean(bindings.delete(name)?)));
            }
        };
        Ok(match access {
            Access::Error(kind) => Step::Error(kind),
            // TODO(anp) Suspend on global accessors in explicit call frames.
            Access::Call { .. } => return Err(Fault::Unsupported),
            Access::Value(value) => {
                if matches!(self, Self::Typeof(_)) {
                    let result = expressions::unary(
                        bindings.host,
                        bindings.budget,
                        bindings.heap,
                        UnaryOp::Typeof,
                        value,
                    )
                    .await?;
                    Step::builtin(dst, result)
                } else if let Some(dst) = dst {
                    Step::Write(dst, value)
                } else {
                    Step::Next
                }
            }
        })
    }
}

pub enum Property {
    Object(Register),
    Array(Register),
    Define(Value, Value, Value),
    Get(Register, Value, Value),
    Set(Value, Value, Value, bool),
}

impl Property {
    pub async fn run<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (dst, result) = match self {
            Self::Object(dst) => (Some(dst), access_vm::new_object(host, budget, heap).await?),
            Self::Array(dst) => (Some(dst), access_vm::new_array(host, budget, heap).await?),
            Self::Get(dst, receiver, key) => (
                Some(dst),
                access_vm::get(host, budget, heap, receiver, key).await?,
            ),
            Self::Define(receiver, key, value) => (
                None,
                access_vm::define(host, budget, heap, receiver, key, value).await?,
            ),
            Self::Set(receiver, key, value, strict) => (
                None,
                access_vm::set(host, budget, heap, receiver, key, value, strict).await?,
            ),
        };
        Ok(Step::builtin(dst, result))
    }
}
