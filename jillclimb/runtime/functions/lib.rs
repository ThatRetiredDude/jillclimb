//! Creation and entry of realm-local ECMAScript function objects.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{Function, FunctionId, FunctionKind, FunctionShape, Register};
use jillclimb_cursor::{Cursor, Receiver};
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_heap::{Batch, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::CodeId;
use jillclimb_property::{Descriptor, Kind};
use jillclimb_to_object::to_object;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

// Function object, length and name properties, their keys and the empty name.
const PLAIN_SLOTS: usize = 6;
const PLAIN_UNITS: usize = "length".len() + "name".len();
// Generators and constructors have a prototype object, property and key.
const PROTOTYPE_SLOTS: usize = PLAIN_SLOTS + 3;
const PROTOTYPE_UNITS: usize = PLAIN_UNITS + "prototype".len();
const CONSTRUCTOR_UNITS: usize = PROTOTYPE_UNITS + "constructor".len();
const LEGACY_UNITS: usize = CONSTRUCTOR_UNITS + "caller".len() + "arguments".len();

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
        let (slots, units) = Self::capacity(meta.kind);
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object = self.create_reserved(host, budget, &mut batch, meta, name)?;
        budget.check(host)?;
        batch.commit();
        Ok(object)
    }

    /// Slot and UTF-16 unit bounds for staging this function and its
    /// properties in an outer transaction. A nonempty name is pre-interned.
    pub const fn capacity(kind: FunctionKind) -> (usize, usize) {
        if matches!(kind, FunctionKind::Normal) {
            // Two additional own accessors and their keys on sloppy functions.
            return (PROTOTYPE_SLOTS + 6, LEGACY_UNITS);
        }
        match Prototypes::for_kind(kind) {
            Prototypes::Plain(_) => (PLAIN_SLOTS, PLAIN_UNITS),
            Prototypes::Generator(_, _) => (PROTOTYPE_SLOTS, PROTOTYPE_UNITS),
            Prototypes::Constructor => (PROTOTYPE_SLOTS + 2, CONSTRUCTOR_UNITS),
        }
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
        self.create_with_heritage(host, budget, batch, meta, name, None)
    }

    /// Set both inheritance links while the constructor and its prototype
    /// are still unpublished. Only a derived constructor has heritage.
    pub fn create_with_heritage<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        meta: Function,
        name: Option<StringId>,
        heritage: Option<Heritage>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if (meta.kind == FunctionKind::DerivedClass) != heritage.is_some() {
            return Err(Fault::InvalidState);
        }
        let prototypes = Prototypes::for_kind(meta.kind);
        let (parent, root) = prototypes.parents(batch, heritage)?;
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
        if meta.kind == FunctionKind::Normal && !meta.strict {
            // ECMA-262 §17 permits these own properties only on ordinary
            // non-strict functions. Function.prototype keeps its throwers.
            for (key, getter) in [
                ("arguments", Intrinsic::LegacyArguments),
                ("caller", Intrinsic::LegacyCaller),
            ] {
                let descriptor = Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind: Kind::Accessor {
                        get: Some(batch.intrinsic(getter)?),
                        set: None,
                    },
                };
                define(host, budget, batch, object, key, descriptor)?;
            }
        }
        if !matches!(prototypes, Prototypes::Plain(_)) {
            let prototype = batch.create_object(host, budget, ObjectKind::Ordinary, root)?;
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
                    writable: !meta.kind.is_class(),
                },
            };
            define(host, budget, batch, object, "prototype", descriptor)?;
            if meta.kind.is_class() {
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
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
    {
        budget.check(host)?;
        let kind = heap.kind(call.callee)?;
        let ObjectKind::Function { home, .. } = kind else {
            return Err(Fault::InvalidState);
        };
        if kind != self.kind(home) {
            return Err(Fault::InvalidState);
        }
        if (call.new_target.is_some() && !meta.kind.is_constructor())
            || (call.new_target.is_none() && meta.kind.is_class())
        {
            return Ok(None);
        }
        if matches!(call.new_target, Some(Construction::Derived(_)))
            != (meta.kind == FunctionKind::DerivedClass)
        {
            return Err(Fault::InvalidState);
        }
        pin!(scopes.reserve(host, budget, 1)).await?;
        let mut construct = None;
        let base = match call.new_target {
            Some(Construction::Derived(target)) => {
                construct = Some(Receiver::Derived);
                scopes.nest_derived(host, budget, self.environment, call.callee, target)?
            }
            Some(Construction::Base { target, prototype }) => {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let instance =
                    heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
                construct = Some(Receiver::Base(instance));
                let base = scopes.nest_callee(
                    host,
                    budget,
                    self.environment,
                    call.callee,
                    Value::Object(instance),
                    Some(target),
                )?;
                if meta.kind.is_class()
                    && !pin!(heap.add_instance_methods(host, budget, call.callee, instance)).await?
                {
                    return Ok(None);
                }
                base
            }
            None if meta.kind.is_arrow() => scopes.nest_checked(host, budget, self.environment)?,
            None => {
                let receiver = if meta.strict {
                    call.receiver
                } else if let Some(object) =
                    pin!(to_object(host, budget, heap, call.receiver)).await?
                {
                    Value::Object(object)
                } else {
                    Value::Object(heap.intrinsic(Intrinsic::Global)?)
                };
                scopes.nest_callee(host, budget, self.environment, call.callee, receiver, None)?
            }
        };
        Ok(Some(Cursor {
            pc: meta.entry,
            base,
            current: base,
            variable_scope: base,
            depth: 0,
            code: Some(self.code),
            origin: jillclimb_cursor::Origin::Defining,
            function: Some(self.function),
            callee: Some(call.callee),
            construct,
            generator: None,
            resumer: None,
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
    /// Inherit new.target without reading its prototype or creating an instance.
    Derived(ObjectId),
}

/// The constructor and prototype selected by a class heritage expression.
/// A null heritage preserves the realm's intrinsic function parent.
#[derive(Clone, Copy)]
pub enum Heritage {
    Null,
    Constructor {
        parent: ObjectId,
        prototype: Option<ObjectId>,
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prototypes {
    Plain(Intrinsic),
    Constructor,
    Generator(Intrinsic, Intrinsic),
}

impl Prototypes {
    const fn for_kind(kind: FunctionKind) -> Self {
        match kind.shape() {
            FunctionShape::Constructor => Self::Constructor,
            FunctionShape::Plain => Self::Plain(Intrinsic::FunctionPrototype),
            FunctionShape::Async => Self::Plain(Intrinsic::AsyncFunctionPrototype),
            FunctionShape::Generator => Self::Generator(
                Intrinsic::GeneratorFunctionPrototype,
                Intrinsic::GeneratorPrototype,
            ),
            FunctionShape::AsyncGenerator => Self::Generator(
                Intrinsic::AsyncGeneratorFunctionPrototype,
                Intrinsic::AsyncGeneratorPrototype,
            ),
        }
    }

    /// Resolve intrinsic parents in the active realm. An explicit superclass
    /// already supplied both links during class evaluation.
    fn parents<H>(
        self,
        heap: &Heap<H>,
        heritage: Option<Heritage>,
    ) -> Result<(ObjectId, Option<ObjectId>), Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (parent, root) = match heritage {
            Some(Heritage::Constructor { parent, prototype }) => return Ok((parent, prototype)),
            Some(Heritage::Null) => (Intrinsic::FunctionPrototype, None),
            None => match self {
                Self::Plain(parent) => (parent, None),
                Self::Constructor => (
                    Intrinsic::FunctionPrototype,
                    Some(Intrinsic::ObjectPrototype),
                ),
                Self::Generator(parent, root) => (parent, Some(root)),
            },
        };
        let parent = heap.intrinsic(parent)?;
        let root = match root {
            Some(id) => Some(heap.intrinsic(id)?),
            None => None,
        };
        Ok((parent, root))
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
