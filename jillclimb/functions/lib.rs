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
use to_object::{get_prototype_from_constructor, to_object};
use value::{ObjectId, PropertyKey, StringId, Value};

// Function object, length and name properties, their keys and the empty name.
pub const METHOD_SLOTS: usize = 6;
pub const METHOD_UNITS: usize = "length".len() + "name".len();
const CONSTRUCTOR_UNITS: usize = METHOD_UNITS + "constructor".len() + "prototype".len();

/// A retained code reference and the lexical environment at creation.
#[derive(Clone, Copy, Debug)]
pub struct Closure {
    pub code: CodeId,
    pub function: FunctionId,
    pub environment: EnvironmentId,
}

impl Closure {
    const fn kind(self) -> ObjectKind {
        ObjectKind::Function {
            program: self.code.0,
            function: self.function.0,
            environment: self.environment.index(),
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
        let constructor = constructable(meta.kind)?;
        // Constructors also need a prototype object and links in both directions.
        let (slots, units) = if constructor {
            (METHOD_SLOTS + 5, CONSTRUCTOR_UNITS)
        } else {
            (METHOD_SLOTS, METHOD_UNITS)
        };
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object = self.create_reserved(host, budget, &mut batch, meta, name)?;
        batch.commit();
        Ok(object)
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
        let constructor = constructable(meta.kind)?;
        let parent = batch.intrinsic(Intrinsic::FunctionPrototype)?;
        let object = batch.create_object(host, budget, self.kind(), Some(parent))?;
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
        if constructor {
            let root = batch.intrinsic(Intrinsic::ObjectPrototype)?;
            let prototype = batch.create_object(host, budget, ObjectKind::Ordinary, Some(root))?;
            let backlink = Descriptor {
                enumerable: false,
                ..Descriptor::data(Value::Object(object))
            };
            define(host, budget, batch, prototype, "constructor", backlink)?;
            let descriptor = Descriptor {
                enumerable: false,
                configurable: false,
                kind: Kind::Data {
                    value: Value::Object(prototype),
                    writable: meta.kind != FunctionKind::Class,
                },
            };
            define(host, budget, batch, object, "prototype", descriptor)?;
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
        call: Invocation,
    ) -> Result<Option<Cursor>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentHost,
    {
        budget.check(host)?;
        if heap.kind(call.callee)? != self.kind() {
            return Err(Fault::InvalidState);
        }
        let constructor = constructable(meta.kind)?;
        if (call.new_target.is_some() && !constructor)
            || (call.new_target.is_none() && meta.kind == FunctionKind::Class)
        {
            return Ok(None);
        }
        pin!(scopes.reserve(host, budget, 1)).await?;
        let mut construct = None;
        let base = if meta.kind == FunctionKind::Arrow {
            // Lexical this and new.target resolve through the captured scope.
            scopes.nest(self.environment)?
        } else {
            let receiver = if let Some(target) = call.new_target {
                let prototype = get_prototype_from_constructor(
                    host,
                    budget,
                    heap,
                    target,
                    Intrinsic::ObjectPrototype,
                )?;
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let instance =
                    heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
                construct = Some(instance);
                Value::Object(instance)
            } else if meta.strict {
                call.receiver
            } else if let Some(object) = pin!(to_object(host, budget, heap, call.receiver)).await? {
                Value::Object(object)
            } else {
                Value::Object(heap.intrinsic(Intrinsic::Global)?)
            };
            scopes.nest_function(self.environment, receiver, call.new_target)?
        };
        Ok(Some(Cursor {
            pc: meta.entry,
            base,
            current: base,
            depth: 0,
            code: Some(self.code),
            function: Some(self.function),
            callee: Some(call.callee),
            construct,
            destination: call.destination,
        }))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Invocation {
    pub callee: ObjectId,
    pub receiver: Value,
    pub new_target: Option<ObjectId>,
    pub destination: Option<Register>,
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
    batch.commit();
    Ok(object)
}

const fn constructable<E>(kind: FunctionKind) -> Result<bool, Fault<E>> {
    if matches!(kind, FunctionKind::Normal | FunctionKind::Class) {
        Ok(true)
    } else if matches!(kind, FunctionKind::Method | FunctionKind::Arrow) {
        Ok(false)
    } else {
        // TODO(anp) Add activation and prototype kinds for generators and async functions.
        Err(Fault::Unsupported)
    }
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
