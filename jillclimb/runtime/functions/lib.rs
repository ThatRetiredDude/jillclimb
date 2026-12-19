//! Creation and entry of realm-local ECMAScript function objects.
#![no_std]

use core::pin::pin;

use jillclimb_bytecode::{Function, FunctionId, FunctionKind, FunctionShape, Register};
use jillclimb_cursor::{Cursor, FrameReturn, Receiver};
use jillclimb_environment::{EnvironmentAccess, EnvironmentId, Environments};
use jillclimb_heap::{Batch, FunctionHome, Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_programs::{CodeId, ProgramHost, Programs, Registry};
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

/// A closure's header and indices come from one borrowed program table.
/// The environment is selected at execution, not encoded in bytecode.
#[derive(Clone, Copy)]
pub struct Closure<'a> {
    registry: &'a Registry,
    code: CodeId,
    function: FunctionId,
    environment: EnvironmentId,
    meta: Function,
}

impl<'a> Closure<'a> {
    pub fn capture<P>(
        programs: &'a Programs<P>,
        budget: &Budget,
        code: CodeId,
        function: FunctionId,
        environment: EnvironmentId,
    ) -> Result<Self, Fault<P::Error>>
    where
        P: ProgramHost,
    {
        Ok(Self {
            registry: programs.registry_ref(budget)?,
            code,
            function,
            environment,
            meta: programs.function(code, function)?,
        })
    }

    pub const fn meta(&self) -> Function {
        self.meta
    }

    pub const fn code(&self) -> CodeId {
        self.code
    }

    pub const fn function(&self) -> FunctionId {
        self.function
    }

    pub const fn environment(&self) -> EnvironmentId {
        self.environment
    }

    pub fn check<H>(&self, budget: &Budget, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        heap.check_payer(budget)?;
        heap.check_programs(*self.registry)
    }

    /// Publish the function and any prototype as a single heap transaction.
    pub async fn create<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        name: Option<StringId>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(budget, heap)?;
        let (slots, units) = Self::capacity(self.meta.kind);
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let object = self.create_reserved(host, budget, &mut batch, name)?;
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
        name: Option<StringId>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.create_with_heritage(host, budget, batch, name, None)
    }

    /// Set both inheritance links while the constructor and its prototype
    /// are still unpublished. Only a derived constructor has heritage.
    pub fn create_with_heritage<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
        name: Option<StringId>,
        heritage: Option<Heritage>,
    ) -> Result<ObjectId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.check(budget, batch)?;
        let meta = self.meta;
        if (meta.kind == FunctionKind::DerivedClass) != heritage.is_some() {
            return Err(Fault::InvalidState);
        }
        let prototypes = Prototypes::for_kind(meta.kind);
        let (parent, root) = prototypes.parents(batch, heritage)?;
        let kind = ObjectKind::Function {
            program: self.code.0,
            function: self.function.0,
            environment: self.environment.index(),
            home: None,
        };
        let object = batch.create_object(host, budget, kind, Some(parent))?;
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
                batch.set_home(object, FunctionHome::Class)?;
            }
        }
        Ok(object)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Invocation<N = ObjectId> {
    pub callee: ObjectId,
    pub receiver: Value,
    pub new_target: Option<N>,
    pub destination: Option<Register>,
}

impl Invocation<Construction> {
    /// Prepare the guest activation without entering the VM recursively.
    /// A missing cursor denotes a guest `TypeError` before entry.
    /// Resolve the function, its entry point and its captured scope from
    /// the callee. An independent function header could change strictness
    /// or redirect execution without changing any of the object's indices.
    pub async fn enter<H, P>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        scopes: &mut Environments<H>,
        programs: &Programs<P>,
    ) -> Result<Option<(Cursor, Function)>, Fault<H::Error>>
    where
        H: HeapHost + EnvironmentAccess<EnvironmentError = <H as Host>::Error>,
        P: ProgramHost + Host<Error = H::Error>,
    {
        budget.check(host)?;
        scopes.check_payer(budget)?;
        let ObjectKind::Function {
            program,
            function,
            environment,
            ..
        } = heap.kind(self.callee)?
        else {
            return Err(Fault::InvalidState);
        };
        let code = CodeId(program);
        let function = FunctionId(function);
        let meta = programs
            .invocation(budget, heap, code)?
            .function(function)
            .ok_or(Fault::InvalidState)?;
        let environment = scopes.environment(environment)?;
        let realm = heap.realm_of(self.callee)?;
        if scopes.realm(environment)? != realm {
            return Err(Fault::InvalidState);
        }
        heap.enter_realm(realm)?;
        if (self.new_target.is_some() && !meta.kind.is_constructor())
            || (self.new_target.is_none() && meta.kind.is_class())
        {
            return Ok(None);
        }
        if matches!(self.new_target, Some(Construction::Derived(_)))
            != (meta.kind == FunctionKind::DerivedClass)
        {
            return Err(Fault::InvalidState);
        }
        pin!(scopes.reserve(host, budget, 1)).await?;
        let mut construct = None;
        let base = match self.new_target {
            Some(Construction::Derived(target)) => {
                construct = Some(Receiver::Derived);
                scopes.nest_derived(host, budget, environment, self.callee, target)?
            }
            Some(Construction::Base { target, prototype }) => {
                pin!(heap.reserve(host, budget, 1, 0)).await?;
                let instance =
                    heap.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
                construct = Some(Receiver::Base(instance));
                let base = scopes.nest_callee(
                    host,
                    budget,
                    environment,
                    self.callee,
                    Value::Object(instance),
                    Some(target),
                )?;
                if meta.kind.is_class()
                    && !pin!(heap.add_instance_methods(host, budget, self.callee, instance)).await?
                {
                    return Ok(None);
                }
                base
            }
            None if meta.kind.is_arrow() => scopes.nest_checked(host, budget, environment)?,
            None => {
                let receiver = if meta.strict {
                    self.receiver
                } else if let Some(object) =
                    pin!(to_object(host, budget, heap, self.receiver)).await?
                {
                    Value::Object(object)
                } else {
                    Value::Object(heap.intrinsic(Intrinsic::Global)?)
                };
                scopes.nest_callee(host, budget, environment, self.callee, receiver, None)?
            }
        };
        Ok(Some((
            Cursor {
                pc: meta.entry,
                base,
                current: base,
                variable_scope: base,
                depth: 0,
                code: Some(code),
                origin: jillclimb_cursor::Origin::Defining,
                function: Some(function),
                callee: Some(self.callee),
                returns: match construct {
                    Some(receiver) => FrameReturn::Construct(receiver, self.destination),
                    None => FrameReturn::Ordinary(self.destination),
                },
            },
            meta,
        )))
    }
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
