//! Closure creation and installation for public and private methods.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bytecode::{Function, MethodKind, PrivateMethodKind};
use jillclimb_functions::{Closure, Heritage};
use jillclimb_heap::{Batch, Heap, HeapHost, PrivateElement};
use jillclimb_policy::{Budget, Fault, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PrivateId, PropertyKey, StringId, Value};

pub enum Definition {
    Public {
        object: ObjectId,
        key: PropertyKey,
        kind: MethodKind,
    },
    Private {
        class: ObjectId,
        id: PrivateId,
        spelling: StringId,
        kind: PrivateMethodKind,
    },
}

impl Definition {
    /// Publish a closure and its property or private element atomically.
    /// The caller reports a rejected definition as a guest `TypeError`.
    /// The closure and metadata must come from the same verified instruction.
    pub async fn install<H>(
        self,
        host: &H,
        budget: &mut Budget,
        heap: &mut Heap<H>,
        closure: Closure,
        meta: Function,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let (home, key, kind) = match self {
            Self::Public { object, key, kind } => (object, key, kind),
            Self::Private {
                class,
                spelling,
                kind,
                ..
            } => {
                let home = if kind.is_static() {
                    class
                } else {
                    heap.home(class)?.ok_or(Fault::InvalidState)?
                };
                (home, PropertyKey::String(spelling), kind.method_kind())
            }
        };
        let (form, enumerable) = match kind {
            MethodKind::ObjectMethod => (Form::Method, true),
            MethodKind::ObjectGetter => (Form::Get, true),
            MethodKind::ObjectSetter => (Form::Set, true),
            MethodKind::ClassMethod => (Form::Method, false),
            MethodKind::ClassGetter => (Form::Get, false),
            MethodKind::ClassSetter => (Form::Set, false),
            _ => return Err(Fault::Unsupported),
        };
        let name = Name::new(heap, key, form)?;
        let (slots, units) = name.capacity(meta)?;
        // Reserve a link for the new property or private element.
        let slots = slots.checked_add(1).ok_or(Fault::Overflow)?;
        pin!(heap.reserve(host, budget, slots, units)).await?;
        let mut batch = heap.batch();
        let name = name.intern(host, budget, &mut batch)?;
        let method = closure.create_reserved(host, budget, &mut batch, meta, Some(name))?;
        batch.set_home(method, home)?;
        if let Self::Private {
            class, id, kind, ..
        } = self
        {
            let element = match form {
                Form::Method => PrivateElement::Method(method),
                Form::Get => PrivateElement::Accessor {
                    get: Some(method),
                    set: None,
                },
                Form::Set => PrivateElement::Accessor {
                    get: None,
                    set: Some(method),
                },
            };
            return batch.define_private_method(host, budget, class, id, element, kind.is_static());
        }
        let change = match form {
            Form::Method => Change::Data {
                value: Some(Value::Object(method)),
                writable: Some(true),
            },
            Form::Get => Change::Accessor {
                get: Some(Some(method)),
                set: None,
            },
            Form::Set => Change::Accessor {
                get: None,
                set: Some(Some(method)),
            },
        };
        let descriptor = Partial {
            configurable: Some(true),
            enumerable: Some(enumerable),
            change,
        };
        batch.commit_define(host, budget, home, key, descriptor)
    }
}

#[derive(Clone, Copy)]
enum Form {
    Method,
    Get,
    Set,
}

struct Name {
    text: Option<StringId>,
    prefix: &'static str,
    brackets: bool,
    units: usize,
}

impl Name {
    fn new<H>(heap: &Heap<H>, key: PropertyKey, form: Form) -> Result<Self, Fault<H::Error>>
    where
        H: HeapHost,
    {
        let prefix = match form {
            Form::Method => "",
            Form::Get => "get ",
            Form::Set => "set ",
        };
        let (text, brackets) = match key {
            PropertyKey::String(id) => (Some(id), false),
            PropertyKey::Symbol(id) => {
                let description = heap.symbol(id)?;
                (description, description.is_some())
            }
        };
        let mut units = prefix
            .len()
            .checked_add(if brackets { 2 } else { 0 })
            .ok_or(Fault::Overflow)?;
        if units != 0
            && let Some(id) = text
        {
            units = units
                .checked_add(heap.string(id)?.len())
                .ok_or(Fault::Overflow)?;
        }
        Ok(Self {
            text,
            prefix,
            brackets,
            units,
        })
    }

    fn capacity<E>(&self, meta: Function) -> Result<(usize, usize), Fault<E>> {
        // Closure capacity already includes the slot for the name.
        let (slots, units) = Closure::capacity(meta)?;
        Ok((slots, units.checked_add(self.units).ok_or(Fault::Overflow)?))
    }

    fn intern<H>(
        self,
        host: &H,
        budget: &mut Budget,
        batch: &mut Batch<'_, H>,
    ) -> Result<StringId, Fault<H::Error>>
    where
        H: HeapHost,
    {
        if self.units == 0
            && let Some(id) = self.text
        {
            return Ok(id);
        }
        batch.create_string(host, budget, self.units, |strings, out, budget| {
            let text = if let Some(id) = self.text {
                strings.get(id).ok_or(Fault::InvalidState)?
            } else {
                &[]
            };
            let units = self
                .prefix
                .encode_utf16()
                .chain(self.brackets.then_some(u16::from(b'[')))
                .chain(text.iter().copied())
                .chain(self.brackets.then_some(u16::from(b']')));
            let mut out = out.iter_mut();
            for unit in units {
                budget.charge(host, Resource::Fuel, 1)?;
                *out.next().ok_or(Fault::Capacity)? = unit;
            }
            if out.next().is_some() {
                return Err(Fault::Capacity);
            }
            Ok(self.units)
        })
    }
}

/// A fixed name comes from verified metadata. An evaluated key can
/// supply a name only when that metadata describes an anonymous function.
pub enum FunctionName {
    Fixed(Option<StringId>),
    Inferred(PropertyKey),
}

/// Stage the function, its inferred name and any inheritance links together.
pub async fn create_function<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    closure: Closure,
    meta: Function,
    name: FunctionName,
    heritage: Option<Heritage>,
) -> Result<ObjectId, Fault<H::Error>>
where
    H: HeapHost,
{
    let (name, inferred) = match name {
        FunctionName::Fixed(id) if meta.name.is_some() == id.is_some() => (id, None),
        FunctionName::Inferred(key) if meta.name.is_none() => {
            (None, Some(Name::new(heap, key, Form::Method)?))
        }
        FunctionName::Fixed(_) | FunctionName::Inferred(_) => return Err(Fault::InvalidState),
    };
    let (slots, units) = if let Some(inferred) = &inferred {
        inferred.capacity(meta)?
    } else {
        Closure::capacity(meta)?
    };
    pin!(heap.reserve(host, budget, slots, units)).await?;
    let mut batch = heap.batch();
    let name = if let Some(inferred) = inferred {
        Some(inferred.intern(host, budget, &mut batch)?)
    } else {
        name
    };
    let function = closure.create_with_heritage(host, budget, &mut batch, meta, name, heritage)?;
    budget.check(host)?;
    batch.commit();
    Ok(function)
}
