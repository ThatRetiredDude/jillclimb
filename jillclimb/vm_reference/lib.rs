//! Resolve guest bindings and properties against realm-local state.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use access_vm::Action;
use bigint_store::{BigIntHost, BigInts};
use bytecode::{ConstantId, Program, Register, UnaryOp};
use call::{Arguments, CallStep};
use environment::{EnvironmentHost, EnvironmentId};
use heap::{Heap, HeapHost};
use lexical::{Access, Bindings};
use policy::{Budget, Fault};
use value::Value;
use vm_flow::{Resume, Step};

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
        let name = pin!(lexical::intern_name(
            bindings.host,
            bindings.budget,
            bindings.heap,
            program,
            id
        ))
        .await?;
        let (access, dst) = match self {
            Self::Read(dst) => (bindings.load(name, false)?, Some(dst)),
            Self::Typeof(dst) => (bindings.load(name, true)?, Some(dst)),
            Self::Initialize(value) => {
                bindings.initialize(name, value)?;
                return Ok(Step::Next);
            }
            Self::Store(value, strict) => (pin!(bindings.store(name, value, strict)).await?, None),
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
            Access::Call { function, receiver } => {
                let args = match self {
                    Self::Read(_) | Self::Typeof(_) => Arguments::None,
                    Self::Store(value, _) | Self::StoreBlockFunction(_, value) => {
                        Arguments::One(value)
                    }
                    Self::Initialize(_) | Self::Delete(_) => return Err(Fault::InvalidState),
                };
                Step::operation(
                    dst,
                    CallStep::Call {
                        callee: function,
                        receiver: Value::Object(receiver),
                        args,
                        resume: Resume::Name {
                            typeof_name: matches!(self, Self::Typeof(_)),
                        },
                    },
                )
            }
            Access::Value(value) => {
                if matches!(self, Self::Typeof(_)) {
                    let result = pin!(expressions::unary(
                        bindings.host,
                        bindings.budget,
                        bindings.heap,
                        UnaryOp::Typeof,
                        value,
                    ))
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
    Key(Register, Value),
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
        integers: &BigInts<H>,
    ) -> Result<Step, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let (dst, receiver, key, action) = match self {
            Self::Object(dst) => {
                let result = pin!(access_vm::new_object(host, budget, heap)).await?;
                return Ok(Step::builtin(Some(dst), result));
            }
            Self::Array(dst) => {
                let result = pin!(access_vm::new_array(host, budget, heap)).await?;
                return Ok(Step::builtin(Some(dst), result));
            }
            Self::Key(dst, key) => (Some(dst), Value::Undefined, key, Action::ResolveKey),
            Self::Get(dst, receiver, key) => (Some(dst), receiver, key, Action::Get),
            Self::Define(receiver, key, value) => (None, receiver, key, Action::Define(value)),
            Self::Set(receiver, key, value, strict) => {
                (None, receiver, key, Action::Set { value, strict })
            }
        };
        let step = pin!(access_vm::begin(
            host, budget, heap, integers, receiver, key, action
        ))
        .await?;
        Ok(Step::operation(dst, step.map_resume(Resume::Property)))
    }
}
