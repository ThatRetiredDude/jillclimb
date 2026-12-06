//! Creation and entry of realm-local ECMAScript function objects.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bytecode::{Function, FunctionId, FunctionKind, Register};
use cursor::Cursor;
use environment::{EnvironmentHost, EnvironmentId, Environments};
use heap::{Batch, Heap, HeapHost, ObjectKind};
use intrinsic::Intrinsic;
use policy::{Budget, Fault};
use programs::CodeId;
use property::{Descriptor, Kind};
use to_object::to_object;
use value::{ObjectId, PropertyKey, StringId, Value};

// Function object, length and name properties, their keys and the empty name.
const PLAIN_SLOTS: usize = 6;
const PLAIN_UNITS: usize = "length".len() + "name".len();
// Generators and constructors have a prototype object, property and key.
const PROTOTYPE_SLOTS: usize = PLAIN_SLOTS + 3;
const PROTOTYPE_UNITS: usize = PLAIN_UNITS + "prototype".len();
const CONSTRUCTOR_UNITS: usize = PROTOTYPE_UNITS + "constructor".len();

/// A retained code reference and the lexical environment at creation.
#[derive(Clone, Copy, Debug)]
pub struct Closure {
    pub code: CodeId,
    pub function: FunctionId,
    pub environment: EnvironmentId,
}

impl Closure {
    const fn kind(self, home: Option<ObjectId>) -> ObjectKind {
        ObjectKind::Function {
            program: self.code.0,
            function: self.function.0,
            environment: self.environment.index(),
            home,
        }
    }

    /// Publish the function and any prototype as a single heap transaction.
    /// Metadata and name must come from the indicated retained function.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        meta: Function,
        name: Option<StringId>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (slots, units) = Self::capacity(meta)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object = self.create_reserved(host, budget, &mut batch, meta, name)?;
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }

    /// Slot and UTF-16 unit bounds for staging this function and its
    /// properties in an outer transaction. A nonempty name is pre-interned.
    pub fn capacity<E>(meta: Function) -> Result<(usize, usize), Fault<E>> {
        Ok(match Prototypes::for_kind(meta.kind)? {
            Prototypes::Plain(_) => (PLAIN_SLOTS, PLAIN_UNITS),
            Prototypes::Generator(_, _) => (PROTOTYPE_SLOTS, PROTOTYPE_UNITS),
            Prototypes::Constructor => (PROTOTYPE_SLOTS + 2, CONSTRUCTOR_UNITS),
        })
    }

    /// Stage a closure inside a larger heap transaction, such as a method
    /// definition that also installs a descriptor on its home object.
    pub fn create_reserved<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        meta: Function,
        name: Option<StringId>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prototypes = Prototypes::for_kind(meta.kind)?;
        let (parent, root) = match prototypes {
            Prototypes::Plain(parent) => (parent, None),
            Prototypes::Constructor => (
                Intrinsic::FunctionPrototype,
                Some(Intrinsic::ObjectPrototype),
            ),
            Prototypes::Generator(parent, root) => (parent, Some(root)),
        };
        let parent = batch.intrinsic(parent)?;
        let object = batch.create_object(host, budget, self.kind(None), Some(parent))?;
        let name = if let Some(id) = name {
            id
        } else {
            batch.intern_str(host, budget, "")?
        };
        for (key, value) in [
            ("length", Value::Number(f64::from(meta.length))),
            ("name", Value::String(name)),
        ] {
            let descriptor = Descriptor {
                configurable: true,
                enumerable: false,
                kind: Kind::Data {
                    value,
                    writable: false,
                },
            };
            define(host, budget, batch, object, key, descriptor)?;
        }
        if let Some(root) = root {
            let root = batch.intrinsic(root)?;
            let prototype = batch.create_object(host, budget, ObjectKind::Ordinary, Some(root))?;
            if prototypes == Prototypes::Constructor {
                let backlink = Descriptor {
                    enumerable: false,
                    ..Descriptor::data(Value::Object(object))
                };
                define(host, budget, batch, prototype, "constructor", backlink)?;
            }
            let descriptor = Descriptor {
                enumerable: false,
                configurable: false,
                kind: Kind::Data {
                    value: Value::Object(prototype),
                    writable: meta.kind != FunctionKind::Class,
                },
            };
            define(host, budget, batch, object, "prototype", descriptor)?;
            if meta.kind == FunctionKind::Class {
                batch.set_home(object, prototype)?;
            }
        }
        Ok(object)
    }

    /// Prepare the guest activation without entering the VM recursively.
    /// A missing cursor denotes a guest `TypeError` before entry.
    pub async fn enter<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        scopes: &mut Environments<H>,
        meta: Function,
        call: Invocation<Construction>,
    ) -> Result<Option<Cursor>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
    {
        budget.check(host)?;
        let kind = heap.kind(call.callee)?;
        let ObjectKind::Function { home, .. } = kind else {
            return Err(Fault::InvalidState);
        };
        if kind != self.kind(home) {
            return Err(Fault::InvalidState);
        }
        let constructor = Prototypes::for_kind(meta.kind)? == Prototypes::Constructor;
        if (call.new_target.is_some() && !constructor)
            || (call.new_target.is_none() && meta.kind == FunctionKind::Class)
        {
            return Ok(None);
        }
        pin!(scopes.reserve(host, budget, 1)).await?;
        let mut construct = None;
        let base = if meta.kind.is_arrow() {
            // Lexical this and new.target resolve through the captured scope.
            scopes.nest_checked(host, budget, self.environment)?
        } else {
            let (receiver, new_target) = match call.new_target {
                Some(Construction::Base { target, prototype }) => {
                    pin!(heap.reserve(host, budget, 1, 0)).await?;
                    let instance =
                        heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
                    construct = Some(instance);
                    (Value::Object(instance), Some(target))
                }
                None => {
                    let value = if meta.strict {
                        call.receiver
                    } else if let Some(object) =
                        pin!(to_object(host, budget, heap, call.receiver)).await?
                    {
                        Value::Object(object)
                    } else {
                        Value::Object(heap.intrinsic(Intrinsic::Global)?)
                    };
                    (value, None)
                }
            };
            scopes.nest_callee(
                host,
                budget,
                self.environment,
                call.callee,
                receiver,
                new_target,
            )?
        };
        Ok(Some(Cursor {
            pc: meta.entry,
            base,
            current: base,
            variable_scope: base,
            depth: 0,
            code: Some(self.code),
            function: Some(self.function),
            callee: Some(call.callee),
            construct,
            generator: None,
            async_body: None,
            destination: call.destination,
        }))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Invocation<N = ObjectId> {
    pub callee: ObjectId,
    pub receiver: Value,
    pub new_target: Option<N>,
    pub destination: Option<Register>,
}

/// A base constructor enters only after its new target's prototype lookup
/// has completed. The lookup may itself have called guest code.
#[derive(Clone, Copy, Debug)]
pub enum Construction {
    Base {
        target: ObjectId,
        prototype: ObjectId,
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prototypes {
    Plain(Intrinsic),
    Constructor,
    Generator(Intrinsic, Intrinsic),
}

impl Prototypes {
    const fn for_kind<E>(kind: FunctionKind) -> Result<Self, Fault<E>> {
        if kind.is_constructor() {
            Ok(Self::Constructor)
        } else if kind.is_async() && kind.is_generator() {
            Ok(Self::Generator(
                Intrinsic::AsyncGeneratorFunctionPrototype,
                Intrinsic::AsyncGeneratorPrototype,
            ))
        } else if kind.is_async() {
            Ok(Self::Plain(Intrinsic::AsyncFunctionPrototype))
        } else if kind.is_generator() {
            Ok(Self::Generator(
                Intrinsic::GeneratorFunctionPrototype,
                Intrinsic::GeneratorPrototype,
            ))
        } else if kind.is_method() || kind.is_arrow() || matches!(kind, FunctionKind::Initializer) {
            Ok(Self::Plain(Intrinsic::FunctionPrototype))
        } else {
            Err(Fault::InvalidState)
        }
    }
}

/// Create a parameter rest array. Excess formal parameters yield an empty
/// array. Elements are own data properties, unaffected by inherited setters.
pub async fn rest<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    args: &[Value],
    start: u32,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let start = usize::try_from(start).map_err(|_| Fault::Overflow)?;
    let args = args.get(start..).unwrap_or_default();
    let length = u32::try_from(args.len()).map_err(|_| Fault::Overflow)?;
    let slots = args
        .len()
        .checked_mul(2)
        .and_then(|n| n.checked_add(1))
        .ok_or(Fault::Overflow)?;
    let units = args.len().checked_mul(10).ok_or(Fault::Overflow)?;
    let parent = heap.intrinsic(Intrinsic::ArrayPrototype)?;
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let object = batch.create_object(
        host,
        budget,
        ObjectKind::Array {
            length,
            writable: true,
        },
        Some(parent),
    )?;
    for (index, value) in (0..length).zip(args) {
        let key = PropertyKey::String(batch.intern_index(host, budget, index)?);
        if !batch.define(host, budget, object, key, Descriptor::data(*value).into())? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(object)
}

fn define<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    object: ObjectId,
    key: &str,
    descriptor: Descriptor,
) -> Result<(), Fault<H::Error>>
where
    H: HeapHost,
{
    let key = PropertyKey::String(heap.intern_str(host, budget, key)?);
    if !heap.define(host, budget, object, key, descriptor.into())? {
        return Err(Fault::InvalidState);
    }
    Ok(())
}
