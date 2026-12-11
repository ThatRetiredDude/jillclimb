//! Creation of an isolated ECMAScript realm's initial object graph.
#![no_std]

use core::f64::consts;
use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_call::ErrorKind;
use jillclimb_heap::{Batch, Heap, HeapHost, INTL_FALLBACK, ObjectKind};
use jillclimb_intrinsic::{
    ArrayMethod, Builtin, CollectionMethod, DateMethod, DisposableMethod, FunctionMethod,
    Intrinsic, IteratorField, Key, NumberMethod, Role, StringMethod, TypedArrayMethod,
    WellKnownSymbol,
};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, RealmId, StringId, Value};

const GLOBALS: &[(Intrinsic, &str)] = &[
    (Intrinsic::Global, "globalThis"),
    (Intrinsic::Atomics, "Atomics"),
    (Intrinsic::Intl, "Intl"),
    (Intrinsic::Temporal, "Temporal"),
    (Intrinsic::Json, "JSON"),
    (Intrinsic::Math, "Math"),
    (Intrinsic::Reflect, "Reflect"),
];

const TAGS: &[(Intrinsic, &str)] = &[
    (Intrinsic::DisposableStackPrototype, "DisposableStack"),
    (
        Intrinsic::AsyncDisposableStackPrototype,
        "AsyncDisposableStack",
    ),
    (Intrinsic::Atomics, "Atomics"),
    (Intrinsic::Intl, "Intl"),
    (Intrinsic::Temporal, "Temporal"),
    (Intrinsic::Json, "JSON"),
    (Intrinsic::Math, "Math"),
    (Intrinsic::Reflect, "Reflect"),
    (Intrinsic::ArrayBufferPrototype, "ArrayBuffer"),
    (Intrinsic::SharedArrayBufferPrototype, "SharedArrayBuffer"),
    (Intrinsic::DataViewPrototype, "DataView"),
    (Intrinsic::BigIntPrototype, "BigInt"),
    (Intrinsic::MapPrototype, "Map"),
    (Intrinsic::SetPrototype, "Set"),
    (Intrinsic::WeakMapPrototype, "WeakMap"),
    (Intrinsic::WeakSetPrototype, "WeakSet"),
    (Intrinsic::WeakRefPrototype, "WeakRef"),
    (
        Intrinsic::FinalizationRegistryPrototype,
        "FinalizationRegistry",
    ),
    (Intrinsic::MapIteratorPrototype, "Map Iterator"),
    (Intrinsic::SetIteratorPrototype, "Set Iterator"),
    (Intrinsic::SymbolPrototype, "Symbol"),
    (Intrinsic::PromisePrototype, "Promise"),
    (Intrinsic::TemporalNow, "Temporal.Now"),
    (Intrinsic::InstantPrototype, "Temporal.Instant"),
    (Intrinsic::PlainDatePrototype, "Temporal.PlainDate"),
    (Intrinsic::PlainTimePrototype, "Temporal.PlainTime"),
    (Intrinsic::PlainDateTimePrototype, "Temporal.PlainDateTime"),
    (Intrinsic::ZonedDateTimePrototype, "Temporal.ZonedDateTime"),
    (Intrinsic::DurationPrototype, "Temporal.Duration"),
    (
        Intrinsic::PlainYearMonthPrototype,
        "Temporal.PlainYearMonth",
    ),
    (Intrinsic::PlainMonthDayPrototype, "Temporal.PlainMonthDay"),
    (Intrinsic::SegmenterPrototype, "Intl.Segmenter"),
    (Intrinsic::NumberFormatPrototype, "Intl.NumberFormat"),
    (Intrinsic::DateTimeFormatPrototype, "Intl.DateTimeFormat"),
    (Intrinsic::CollatorPrototype, "Intl.Collator"),
    (Intrinsic::PluralRulesPrototype, "Intl.PluralRules"),
    (Intrinsic::DisplayNamesPrototype, "Intl.DisplayNames"),
    (Intrinsic::DurationFormatPrototype, "Intl.DurationFormat"),
    (Intrinsic::ListFormatPrototype, "Intl.ListFormat"),
    (
        Intrinsic::RelativeTimeFormatPrototype,
        "Intl.RelativeTimeFormat",
    ),
    (Intrinsic::LocalePrototype, "Intl.Locale"),
    (Intrinsic::GeneratorFunctionPrototype, "GeneratorFunction"),
    (Intrinsic::GeneratorPrototype, "Generator"),
    (Intrinsic::AsyncFunctionPrototype, "AsyncFunction"),
    (
        Intrinsic::AsyncGeneratorFunctionPrototype,
        "AsyncGeneratorFunction",
    ),
    (Intrinsic::AsyncGeneratorPrototype, "AsyncGenerator"),
    (Intrinsic::ArrayIteratorPrototype, "Array Iterator"),
    (Intrinsic::IteratorHelperPrototype, "Iterator Helper"),
    (Intrinsic::StringIteratorPrototype, "String Iterator"),
    (
        Intrinsic::RegExpStringIteratorPrototype,
        "RegExp String Iterator",
    ),
    (
        Intrinsic::SegmentIteratorPrototype,
        "Segmenter String Iterator",
    ),
];

const NUMBERS: &[(Intrinsic, &str, f64)] = &[
    (Intrinsic::Global, "Infinity", f64::INFINITY),
    (Intrinsic::Global, "NaN", f64::NAN),
    (Intrinsic::Math, "E", consts::E),
    (Intrinsic::Math, "LN10", consts::LN_10),
    (Intrinsic::Math, "LN2", consts::LN_2),
    (Intrinsic::Math, "LOG10E", consts::LOG10_E),
    (Intrinsic::Math, "LOG2E", consts::LOG2_E),
    (Intrinsic::Math, "PI", consts::PI),
    (Intrinsic::Math, "SQRT1_2", consts::FRAC_1_SQRT_2),
    (Intrinsic::Math, "SQRT2", consts::SQRT_2),
    (Intrinsic::Number, "EPSILON", f64::EPSILON),
    (
        Intrinsic::Number,
        "MAX_SAFE_INTEGER",
        9_007_199_254_740_991.0,
    ),
    (
        Intrinsic::Number,
        "MIN_SAFE_INTEGER",
        -9_007_199_254_740_991.0,
    ),
    (Intrinsic::Number, "MAX_VALUE", f64::MAX),
    (Intrinsic::Number, "MIN_VALUE", f64::from_bits(1)),
    (Intrinsic::Number, "NaN", f64::NAN),
    (Intrinsic::Number, "NEGATIVE_INFINITY", f64::NEG_INFINITY),
    (Intrinsic::Number, "POSITIVE_INFINITY", f64::INFINITY),
];

const ELEMENT_WIDTHS: &[(Intrinsic, Intrinsic, u8)] = &[
    (Intrinsic::Int8Array, Intrinsic::Int8ArrayPrototype, 1),
    (Intrinsic::Uint8Array, Intrinsic::Uint8ArrayPrototype, 1),
    (
        Intrinsic::Uint8ClampedArray,
        Intrinsic::Uint8ClampedArrayPrototype,
        1,
    ),
    (Intrinsic::Int16Array, Intrinsic::Int16ArrayPrototype, 2),
    (Intrinsic::Uint16Array, Intrinsic::Uint16ArrayPrototype, 2),
    (Intrinsic::Int32Array, Intrinsic::Int32ArrayPrototype, 4),
    (Intrinsic::Uint32Array, Intrinsic::Uint32ArrayPrototype, 4),
    (
        Intrinsic::BigInt64Array,
        Intrinsic::BigInt64ArrayPrototype,
        8,
    ),
    (
        Intrinsic::BigUint64Array,
        Intrinsic::BigUint64ArrayPrototype,
        8,
    ),
    (Intrinsic::Float16Array, Intrinsic::Float16ArrayPrototype, 2),
    (Intrinsic::Float32Array, Intrinsic::Float32ArrayPrototype, 4),
    (Intrinsic::Float64Array, Intrinsic::Float64ArrayPrototype, 8),
];

const ALIASES: &[(Builtin, Intrinsic, Key)] = &[
    (
        Builtin::Disposable(DisposableMethod::Dispose),
        Intrinsic::DisposableStackPrototype,
        Key::Symbol(WellKnownSymbol::Dispose),
    ),
    (
        Builtin::Disposable(DisposableMethod::DisposeAsync),
        Intrinsic::AsyncDisposableStackPrototype,
        Key::Symbol(WellKnownSymbol::AsyncDispose),
    ),
    (
        Builtin::Collection(CollectionMethod::SetValues),
        Intrinsic::SetPrototype,
        Key::String("keys"),
    ),
    (
        Builtin::Collection(CollectionMethod::SetValues),
        Intrinsic::SetPrototype,
        Key::Symbol(WellKnownSymbol::Iterator),
    ),
    (
        Builtin::Collection(CollectionMethod::MapEntries),
        Intrinsic::MapPrototype,
        Key::Symbol(WellKnownSymbol::Iterator),
    ),
    (
        Builtin::Array(ArrayMethod::ToString),
        Intrinsic::TypedArrayPrototype,
        Key::String("toString"),
    ),
    (
        Builtin::TypedArray(TypedArrayMethod::Values),
        Intrinsic::TypedArrayPrototype,
        Key::Symbol(WellKnownSymbol::Iterator),
    ),
    (
        Builtin::Array(ArrayMethod::Values),
        Intrinsic::ArrayPrototype,
        Key::Symbol(WellKnownSymbol::Iterator),
    ),
    (
        Builtin::String(StringMethod::TrimStart),
        Intrinsic::StringPrototype,
        Key::String("trimLeft"),
    ),
    (
        Builtin::String(StringMethod::TrimEnd),
        Intrinsic::StringPrototype,
        Key::String("trimRight"),
    ),
    (
        Builtin::Date(DateMethod::ToUtcString),
        Intrinsic::DatePrototype,
        Key::String("toGMTString"),
    ),
    (
        Builtin::Number(NumberMethod::ParseFloat),
        Intrinsic::Number,
        Key::String("parseFloat"),
    ),
    (
        Builtin::Number(NumberMethod::ParseInt),
        Intrinsic::Number,
        Key::String("parseInt"),
    ),
];

const UNSCOPABLES: &[&str] = &[
    "at",
    "copyWithin",
    "entries",
    "fill",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "flat",
    "flatMap",
    "includes",
    "keys",
    "toReversed",
    "toSorted",
    "toSpliced",
    "values",
];

/// An immutable initial object graph with no guest code or bound capabilities.
/// Construction and each independent copy require storage credit and
/// honor cancellation. Neither spends guest execution fuel.
pub struct Pristine<H: HeapHost> {
    heap: Heap<H>,
}

impl<H: HeapHost> Pristine<H> {
    pub fn new(host: &H, policy: &Policy) -> impl Future<Output = Result<Self, Fault<H::Error>>> {
        Self::prepare(host, policy, Heap::new())
    }

    /// Omit the Intl namespace. Arrays and numeric values use the
    /// ECMA-262 toLocaleString algorithms, including in secondary realms.
    pub fn without_intl(
        host: &H,
        policy: &Policy,
    ) -> impl Future<Output = Result<Self, Fault<H::Error>>> {
        Self::prepare(host, policy, Heap::without_intl())
    }

    async fn prepare(host: &H, policy: &Policy, heap: Heap<H>) -> Result<Self, Fault<H::Error>> {
        let mut budget = Budget::new(policy);
        budget.start_execution();
        let mut setup = budget.host_setup();
        let heap = pin!(initialize_heap(host, setup.budget(), heap)).await?;
        Ok(Self { heap })
    }

    /// Copy only the original heap. Never transfer the template's policy.
    pub async fn instantiate(
        &self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<Heap<H>, Fault<H::Error>> {
        let mut setup = budget.host_setup();
        pin!(self.heap.duplicate(host, setup.budget())).await
    }
}

// Keys reused throughout installation. Interning each one here avoids repeated
// searches while defining hundreds of function objects.
struct Installer<'a, H: HeapHost> {
    host: &'a H,
    budget: &'a mut Budget,
    heap: &'a mut Heap<H>,
    length: PropertyKey,
    name: PropertyKey,
    prototype: PropertyKey,
    constructor: PropertyKey,
    message: PropertyKey,
    empty: StringId,
}

impl<'a, H: HeapHost> Installer<'a, H> {
    fn new(
        host: &'a H,
        budget: &'a mut Budget,
        heap: &'a mut Heap<H>,
    ) -> Result<Self, Fault<H::Error>> {
        if heap.realm() == RealmId::PRIMARY {
            heap.initialize_roots(host, budget)?;
        }
        let length = PropertyKey::String(heap.intern_str(host, budget, "length")?);
        let name = PropertyKey::String(heap.intern_str(host, budget, "name")?);
        let prototype = PropertyKey::String(heap.intern_str(host, budget, "prototype")?);
        let constructor = PropertyKey::String(heap.intern_str(host, budget, "constructor")?);
        let message = PropertyKey::String(heap.intern_str(host, budget, "message")?);
        let empty = heap.intern_str(host, budget, "")?;
        // Iterator methods install their own names. Result names must
        // also exist before the first step can return a proxy.
        for field in IteratorField::RESULTS {
            heap.intern(host, budget, field.units())?;
        }
        Ok(Self {
            host,
            budget,
            heap,
            length,
            name,
            prototype,
            constructor,
            message,
            empty,
        })
    }

    fn populate(&mut self) -> Result<(), Fault<H::Error>> {
        for &root in Intrinsic::ALL {
            let parent = if let Some(id) = root.parent() {
                Some(self.heap.intrinsic(id)?)
            } else {
                None
            };
            let kind = if root == Intrinsic::ArrayPrototype {
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                }
            } else if root == Intrinsic::StringPrototype {
                ObjectKind::String(self.empty)
            } else if root == Intrinsic::BooleanPrototype {
                ObjectKind::Boolean(false)
            } else if root == Intrinsic::NumberPrototype {
                ObjectKind::Number(0.0)
            } else if root == Intrinsic::Intl {
                let name = self
                    .heap
                    .intern_str(self.host, self.budget, INTL_FALLBACK)?;
                let fallback = self
                    .heap
                    .create_symbol(self.host, self.budget, Some(name))?;
                ObjectKind::Intl { fallback }
            } else {
                ObjectKind::Ordinary
            };
            let object = self
                .heap
                .create_object(self.host, self.budget, kind, parent)?;
            self.heap.install_intrinsic(root, object)?;
            if root == Intrinsic::RegExp {
                self.heap.initialize_regexp(self.host, self.budget)?;
            }
        }
        for &key in WellKnownSymbol::ALL {
            if self.heap.realm() == RealmId::PRIMARY {
                let description =
                    self.heap
                        .intern_str(self.host, self.budget, key.description())?;
                let symbol = self
                    .heap
                    .create_symbol(self.host, self.budget, Some(description))?;
                self.heap.install_symbol(key, symbol)?;
            }
            let symbol = self.heap.well_known(key)?;
            self.data(
                Intrinsic::Symbol,
                Key::String(key.key()),
                fixed(Value::Symbol(symbol)),
            )?;
        }
        for &method in Builtin::ALL {
            self.install(method)?;
        }
        for &(root, name) in GLOBALS {
            if root == Intrinsic::Intl && !self.heap.has_intl() {
                continue;
            }
            let object = self.heap.intrinsic(root)?;
            self.data(
                Intrinsic::Global,
                Key::String(name),
                method(Value::Object(object)),
            )?;
        }
        let now = self.heap.intrinsic(Intrinsic::TemporalNow)?;
        self.data(
            Intrinsic::Temporal,
            Key::String("Now"),
            method(Value::Object(now)),
        )?;
        for &(root, tag) in TAGS {
            let id = self.heap.intern_str(self.host, self.budget, tag)?;
            self.data(
                root,
                Key::Symbol(WellKnownSymbol::ToStringTag),
                attribute(Value::String(id)),
            )?;
        }
        for &(root, name, number) in NUMBERS {
            self.data(root, Key::String(name), fixed(Value::Number(number)))?;
        }
        self.data(
            Intrinsic::Global,
            Key::String("undefined"),
            fixed(Value::Undefined),
        )?;

        let key = self.key(Key::String("BYTES_PER_ELEMENT"))?;
        for &(constructor, prototype, width) in ELEMENT_WIDTHS {
            let descriptor = fixed(Value::Number(f64::from(width))).into();
            self.define(self.heap.intrinsic(constructor)?, key, descriptor)?;
            self.define(self.heap.intrinsic(prototype)?, key, descriptor)?;
        }
        let table = self
            .heap
            .create_object(self.host, self.budget, ObjectKind::Ordinary, None)?;
        for &entry in UNSCOPABLES {
            let key = self.key(Key::String(entry))?;
            self.define(table, key, Descriptor::data(Value::Boolean(true)).into())?;
        }
        self.data(
            Intrinsic::ArrayPrototype,
            Key::Symbol(WellKnownSymbol::Unscopables),
            attribute(Value::Object(table)),
        )?;
        self.budget.check(self.host)
    }

    fn install(&mut self, builtin: Builtin) -> Result<(), Fault<H::Error>> {
        let def = builtin.definition();
        let id = if let Some(root) = builtin.original() {
            let id = self.heap.intrinsic(root)?;
            self.heap.set_kind(id, ObjectKind::Builtin(builtin))?;
            id
        } else {
            let proto = self.heap.intrinsic(Intrinsic::FunctionPrototype)?;
            self.heap.create_object(
                self.host,
                self.budget,
                ObjectKind::Builtin(builtin),
                Some(proto),
            )?
        };
        let metadata = |value| {
            if def.role == Role::ThrowTypeError {
                fixed(value)
            } else {
                attribute(value)
            }
        };
        let name = self.heap.intern_str(self.host, self.budget, def.name)?;
        self.define(
            id,
            self.length,
            metadata(Value::Number(f64::from(def.length))).into(),
        )?;
        self.define(id, self.name, metadata(Value::String(name)).into())?;
        let value = Value::Object(id);
        let descriptor = match def.role {
            Role::FunctionPrototype | Role::LegacyGetter => return Ok(()),
            Role::ThrowTypeError => {
                self.heap.prevent_extensions(self.host, self.budget, id)?;
                let restricted = Descriptor {
                    configurable: true,
                    enumerable: false,
                    kind: Kind::Accessor {
                        get: Some(id),
                        set: Some(id),
                    },
                };
                self.data(def.owner, def.key, restricted)?;
                return self.data(def.owner, Key::String("arguments"), restricted);
            }
            Role::Constructor {
                function,
                prototype,
            } => {
                self.link(id, prototype, name)?;
                if def.owner == function {
                    // Abstract intrinsics such as %TypedArray% have no global binding.
                    return Ok(());
                }
                method(value).into()
            }
            Role::ConstructorWithoutPrototype { .. } => method(value).into(),
            Role::Method => {
                let descriptor = if builtin == Builtin::Function(FunctionMethod::HasInstance) {
                    fixed(value)
                } else if def.key == Key::Symbol(WellKnownSymbol::ToPrimitive) {
                    attribute(value)
                } else {
                    method(value)
                };
                descriptor.into()
            }
            Role::Getter => Partial {
                configurable: Some(true),
                enumerable: Some(false),
                change: Change::Accessor {
                    get: Some(Some(id)),
                    set: None,
                },
            },
            Role::Setter => Partial {
                configurable: Some(true),
                enumerable: Some(false),
                change: Change::Accessor {
                    get: None,
                    set: Some(Some(id)),
                },
            },
        };
        let owner = self.heap.intrinsic(def.owner)?;
        let key = if def.key == Key::String(def.name) {
            PropertyKey::String(name)
        } else {
            self.key(def.key)?
        };
        self.define(owner, key, descriptor)?;
        for &(target, root, key) in ALIASES {
            if builtin == target {
                self.data(root, key, method(value))?;
            }
        }
        Ok(())
    }

    fn link(
        &mut self,
        id: ObjectId,
        prototype: Intrinsic,
        name: StringId,
    ) -> Result<(), Fault<H::Error>> {
        let proto = self.heap.intrinsic(prototype)?;
        self.define(id, self.prototype, fixed(Value::Object(proto)).into())?;
        let generator = if prototype == Intrinsic::GeneratorFunctionPrototype {
            Some(Intrinsic::GeneratorPrototype)
        } else if prototype == Intrinsic::AsyncGeneratorFunctionPrototype {
            Some(Intrinsic::AsyncGeneratorPrototype)
        } else {
            None
        };
        if generator.is_some() || prototype == Intrinsic::AsyncFunctionPrototype {
            self.define(proto, self.constructor, attribute(Value::Object(id)).into())?;
        } else if prototype != Intrinsic::IteratorPrototype {
            // Iterator.prototype has a constructor accessor.
            self.define(proto, self.constructor, method(Value::Object(id)).into())?;
        }
        if let Some(generator) = generator {
            let generator = self.heap.intrinsic(generator)?;
            self.define(
                proto,
                self.prototype,
                attribute(Value::Object(generator)).into(),
            )?;
            self.define(
                generator,
                self.constructor,
                attribute(Value::Object(proto)).into(),
            )?;
        }
        if prototype == Intrinsic::ErrorPrototype
            || prototype.parent() == Some(Intrinsic::ErrorPrototype)
        {
            self.define(proto, self.name, method(Value::String(name)).into())?;
            self.define(
                proto,
                self.message,
                method(Value::String(self.empty)).into(),
            )?;
        }
        Ok(())
    }

    fn key(&mut self, key: Key) -> Result<PropertyKey, Fault<H::Error>> {
        match key {
            Key::String(name) => Ok(PropertyKey::String(self.heap.intern_str(
                self.host,
                self.budget,
                name,
            )?)),
            Key::Symbol(name) => Ok(PropertyKey::Symbol(self.heap.well_known(name)?)),
        }
    }

    fn data(
        &mut self,
        root: Intrinsic,
        key: Key,
        descriptor: Descriptor,
    ) -> Result<(), Fault<H::Error>> {
        let id = self.heap.intrinsic(root)?;
        let key = self.key(key)?;
        self.define(id, key, descriptor.into())
    }

    fn define(
        &mut self,
        id: ObjectId,
        key: PropertyKey,
        descriptor: Partial,
    ) -> Result<(), Fault<H::Error>> {
        if self
            .heap
            .define(self.host, self.budget, id, key, descriptor)?
        {
            Ok(())
        } else {
            Err(Fault::InvalidState)
        }
    }
}

// Bound the two reservations before publishing any objects. String interning
// and accessor merging can leave unused capacity for later guest allocations.
#[derive(Default)]
struct Capacity {
    slots: usize,
    units: usize,
}

impl Capacity {
    fn realm() -> Option<Self> {
        let mut c = Self::default();
        c.add(Intrinsic::ALL.len().checked_mul(2)?, 0)?;
        // Match history follows the original RegExp constructor.
        c.add(2, 0)?;
        c.add(6, "lengthnameprototypeconstructormessage".len())?;
        c.add(2, INTL_FALLBACK.len())?;
        for field in IteratorField::RESULTS {
            c.add(1, field.units().len())?;
        }
        // Restricted arguments accessor and two additional generator links.
        c.add(4, "arguments".len())?;
        for &key in WellKnownSymbol::ALL {
            // Root, symbol, description, constructor property, property key.
            c.add(5, key.key().len().checked_add(key.description().len())?)?;
        }
        for &builtin in Builtin::ALL {
            let def = builtin.definition();
            // Function object, length and name properties, name string and owner's property.
            c.add(5, def.name.len())?;
            if let Key::String(key) = def.key
                && key != def.name
            {
                c.add(1, key.len())?;
            }
            if let Role::Constructor { prototype, .. } = def.role {
                c.add(2, 0)?;
                if prototype == Intrinsic::ErrorPrototype
                    || prototype.parent() == Some(Intrinsic::ErrorPrototype)
                {
                    c.add(2, 0)?;
                }
            }
        }
        c.add(2, "Now".len())?;
        for &(_, key) in GLOBALS.iter().chain(TAGS) {
            c.add(2, key.len())?;
        }
        for &(_, key, _) in NUMBERS {
            c.add(2, key.len())?;
        }
        for &(_, _, key) in ALIASES {
            match key {
                Key::String(s) => c.add(2, s.len())?,
                Key::Symbol(_) => c.add(1, 0)?,
            }
        }
        // The undefined binding and key, the unscopables object and its property.
        c.add(4, "undefined".len())?;
        c.add(1, "BYTES_PER_ELEMENT".len())?;
        c.add(ELEMENT_WIDTHS.len().checked_mul(2)?, 0)?;
        for s in UNSCOPABLES {
            c.add(2, s.len())?;
        }
        Some(c)
    }

    fn add(&mut self, slots: usize, units: usize) -> Option<()> {
        self.slots = self.slots.checked_add(slots)?;
        self.units = self.units.checked_add(units)?;
        Some(())
    }
}

/// Bound the table, objects and strings for another realm in this heap.
pub fn additional_capacity() -> Option<(usize, usize)> {
    let capacity = Capacity::realm()?;
    Some((capacity.slots.checked_add(1)?, capacity.units))
}

/// Install a pristine realm in an unpublished batch. The caller can add
/// explicit bindings before restoring the caller realm and committing.
pub fn populate<H>(
    host: &H,
    budget: &mut Budget,
    batch: &mut Batch<'_, H>,
    scope: NonZeroU32,
) -> Result<RealmId, Fault<H::Error>>
where
    H: HeapHost,
{
    let realm = batch.append_roots(host, budget, scope)?;
    Installer::new(host, budget, batch)?.populate()?;
    budget.check(host)?;
    Ok(realm)
}

/// Return the entire populated heap or release both buffers and their charges.
pub fn initialize<H>(
    host: &H,
    budget: &mut Budget,
) -> impl Future<Output = Result<Heap<H>, Fault<H::Error>>>
where
    H: HeapHost,
{
    initialize_heap(host, budget, Heap::new())
}

async fn initialize_heap<H>(
    host: &H,
    budget: &mut Budget,
    mut heap: Heap<H>,
) -> Result<Heap<H>, Fault<H::Error>>
where
    H: HeapHost,
{
    budget.check(host)?;
    let before = budget.used(Resource::MemoryBytes);
    let capacity = Capacity::realm().ok_or(Fault::Overflow)?;
    pin!(heap.reserve(host, budget, capacity.slots, capacity.units)).await?;
    let result =
        Installer::new(host, budget, &mut heap).and_then(|mut installer| installer.populate());
    // The unpublished heap owns only storage acquired since entry.
    if let Err(error) = result {
        let reserved = budget
            .used(Resource::MemoryBytes)
            .checked_sub(before)
            .ok_or(Fault::InvalidState)?;
        budget.release(Resource::MemoryBytes, reserved)?;
        return Err(error);
    }
    Ok(heap)
}

/// Create a fresh exception even if guest code replaced the global constructor.
pub async fn guest_error<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    kind: ErrorKind,
) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost,
{
    let prototype = heap.intrinsic(kind.prototype())?;
    pin!(heap.reserve(host, budget, 1, 0)).await?;
    let object = heap.create_object(host, budget, ObjectKind::Error, Some(prototype))?;
    Ok(Value::Object(object))
}

const fn method(value: Value) -> Descriptor {
    Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Data {
            value,
            writable: true,
        },
    }
}

const fn attribute(value: Value) -> Descriptor {
    Descriptor {
        configurable: true,
        enumerable: false,
        kind: Kind::Data {
            value,
            writable: false,
        },
    }
}

const fn fixed(value: Value) -> Descriptor {
    Descriptor {
        configurable: false,
        ..attribute(value)
    }
}
