//! Resolve decoded constant names against the running instance.
#![no_std]
#![forbid(unsafe_code)]

use access::{Get, Set};
use bytecode::{Constant, ConstantId, Program, Text};
use call::ErrorKind;
use environment::{Assignment, EnvironmentHost, EnvironmentId, Environments};
use heap::{Heap, HeapHost};
use intrinsic::Intrinsic;
use policy::{Budget, Fault, Resource};
use value::{ObjectId, PropertyKey, StringId, Value};

pub struct Bindings<'a, H: HeapHost + EnvironmentHost> {
    pub host: &'a H,
    pub budget: &'a mut Budget,
    pub heap: &'a mut Heap<H>,
    pub env: &'a mut Environments<H>,
    pub scope: EnvironmentId,
}

impl<H: HeapHost + EnvironmentHost> Bindings<'_, H> {
    pub fn initialize(&mut self, name: StringId, value: Value) -> Result<(), Fault<H::Error>> {
        let id = self
            .env
            .own(self.host, self.budget, self.scope, name)?
            .ok_or(Fault::InvalidState)?;
        self.env.initialize(id, value)
    }

    /// Only typeof may tolerate an unresolvable name. A binding still
    /// awaiting its initializer throws in either mode.
    pub fn load(&mut self, name: StringId, allow_missing: bool) -> Result<Access, Fault<H::Error>> {
        if let Some(binding) = self.env.resolve(self.host, self.budget, self.scope, name)? {
            return Ok(match self.env.get(binding)? {
                Some(value) => Access::Value(value),
                None => Access::Error(ErrorKind::Reference),
            });
        }
        let receiver = self.heap.intrinsic(Intrinsic::Global)?;
        let key = PropertyKey::String(name);
        Ok(
            match access::lookup(self.host, self.budget, self.heap, receiver, key)? {
                Some(Get::Value(value)) => Access::Value(value),
                Some(Get::Getter(function)) => Access::Call { function, receiver },
                None if allow_missing => Access::Value(Value::Undefined),
                None => Access::Error(ErrorKind::Reference),
            },
        )
    }

    pub async fn store(
        &mut self,
        name: StringId,
        value: Value,
        strict: bool,
    ) -> Result<Access, Fault<H::Error>> {
        if let Some(binding) = self.env.resolve(self.host, self.budget, self.scope, name)? {
            return Ok(match self.env.set(binding, value, strict)? {
                Assignment::Done => Access::Value(value),
                Assignment::Uninitialized => Access::Error(ErrorKind::Reference),
                Assignment::Immutable => Access::Error(ErrorKind::Type),
            });
        }
        let receiver = self.heap.intrinsic(Intrinsic::Global)?;
        let key = PropertyKey::String(name);
        if strict
            && self
                .heap
                .lookup(self.host, self.budget, receiver, key)?
                .is_none()
        {
            return Ok(Access::Error(ErrorKind::Reference));
        }
        let accepted = match access::prepare_set(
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
                    self.heap.reserve(self.host, self.budget, 1, 0).await?;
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

    /// Sloppy identifier deletion. Lexical bindings are non-deletable.
    pub fn delete(&mut self, name: StringId) -> Result<bool, Fault<H::Error>> {
        if self
            .env
            .resolve(self.host, self.budget, self.scope, name)?
            .is_some()
        {
            return Ok(false);
        }
        let global = self.heap.intrinsic(Intrinsic::Global)?;
        self.heap
            .delete(self.host, self.budget, global, PropertyKey::String(name))
    }
}

/// A getter or setter runs on the explicit VM stack with the global
/// object as receiver. The setter receives the assigned value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Access {
    Value(Value),
    Error(ErrorKind),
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
    heap.reserve(host, budget, 1, units.len()).await?;
    intern(host, budget, heap, units)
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
    intern_text(host, budget, heap, program, text).await
}

fn intern<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    units: impl ExactSizeIterator<Item = u16>,
) -> Result<StringId, Fault<H::Error>>
where
    H: HeapHost,
{
    heap.create_string(host, budget, units.len(), |_, dest, budget| {
        for (slot, unit) in dest.iter_mut().zip(units) {
            budget.charge(host, Resource::Fuel, 1)?;
            *slot = unit;
        }
        Ok(dest.len())
    })
}
