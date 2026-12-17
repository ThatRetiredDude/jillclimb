//! ECMAScript property descriptors and ordinary property compatibility.

#![no_std]

use jillclimb_value::{ObjectId, Value};

/// All attributes of an own property. Accessor IDs must refer to callable objects.
#[derive(Clone, Copy, Debug)]
pub struct Descriptor {
    pub configurable: bool,
    pub enumerable: bool,
    pub kind: Kind,
}

impl Descriptor {
    /// Attributes requested by `CreateDataProperty`.
    pub const fn data(value: Value) -> Self {
        Self {
            configurable: true,
            enumerable: true,
            kind: Kind::Data {
                value,
                writable: true,
            },
        }
    }

    pub const fn attributes(self) -> Attributes {
        Attributes {
            configurable: self.configurable,
            enumerable: self.enumerable,
            kind: match self.kind {
                Kind::Data { writable, .. } => AttributeKind::Data { writable },
                Kind::Accessor { get, set } => AttributeKind::Accessor { get, set },
            },
        }
    }
}

/// A property query that cannot expose the stored data value.
#[derive(Clone, Copy, Debug)]
pub struct Attributes {
    pub configurable: bool,
    pub enumerable: bool,
    pub kind: AttributeKind,
}

#[derive(Clone, Copy, Debug)]
pub enum AttributeKind {
    Data {
        writable: bool,
    },
    Accessor {
        get: Option<ObjectId>,
        set: Option<ObjectId>,
    },
}

/// The only possible attributes of an in-bounds typed array element.
#[derive(Clone, Copy, Debug)]
pub enum Element {
    Mutable,
    Immutable,
}

impl Element {
    pub const fn attributes(self) -> Attributes {
        let writable = matches!(self, Self::Mutable);
        Attributes {
            configurable: writable,
            enumerable: true,
            kind: AttributeKind::Data { writable },
        }
    }

    /// Private native completions use a boolean for indexed metadata.
    /// A descriptor object and an absent property have disjoint encodings.
    pub const fn reply(self) -> Value {
        Value::Boolean(matches!(self, Self::Mutable))
    }

    pub const fn from_reply(value: Value) -> Option<Self> {
        match value {
            Value::Boolean(true) => Some(Self::Mutable),
            Value::Boolean(false) => Some(Self::Immutable),
            Value::Undefined
            | Value::Null
            | Value::Number(_)
            | Value::String(_)
            | Value::Object(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Data {
        value: Value,
        writable: bool,
    },
    Accessor {
        get: Option<ObjectId>,
        set: Option<ObjectId>,
    },
}

/// A proposed change. Absent attributes do not change the corresponding existing fields.
#[derive(Clone, Copy, Debug, Default)]
pub struct Partial {
    pub configurable: Option<bool>,
    pub enumerable: Option<bool>,
    pub change: Change,
}

impl Partial {
    /// Change only the value of an existing property.
    pub const fn value(value: Value) -> Self {
        Self {
            configurable: None,
            enumerable: None,
            change: Change::Data {
                value: Some(value),
                writable: None,
            },
        }
    }

    /// Complete missing fields with their ECMAScript defaults.
    pub fn complete(self) -> Descriptor {
        self.merge(Descriptor {
            configurable: false,
            enumerable: false,
            kind: Kind::Data {
                value: Value::Undefined,
                writable: false,
            },
        })
    }

    /// ECMA-262 `ValidateAndApplyPropertyDescriptor`, returning `None` on rejection.
    ///
    /// The caller validates handles, including callability of accessors, before use.
    /// It supplies a fallible `SameValue` to meter string and `BigInt` comparisons.
    /// No property is mutated until the caller installs the result.
    pub fn apply<E>(
        self,
        current: Option<Descriptor>,
        extensible: bool,
        same_value: impl FnOnce(Value, Value) -> Result<bool, E>,
    ) -> Result<Option<Descriptor>, E> {
        let Some(current) = current else {
            return Ok(extensible.then(|| self.complete()));
        };
        let updated = self.merge(current);
        if current.configurable {
            return Ok(Some(updated));
        }
        if updated.configurable || current.enumerable != updated.enumerable {
            return Ok(None);
        }
        match (current.kind, updated.kind) {
            (Kind::Data { writable: true, .. }, Kind::Data { .. }) => Ok(Some(updated)),
            (
                Kind::Data {
                    value,
                    writable: false,
                },
                Kind::Data {
                    writable: false, ..
                },
            ) => {
                if let Change::Data {
                    value: Some(next), ..
                } = self.change
                    && !same_value(next, value)?
                {
                    return Ok(None);
                }
                // Even if SameValue accepts two NaNs, retain the original bit pattern.
                Ok(Some(current))
            }
            (
                Kind::Accessor { get, set },
                Kind::Accessor {
                    get: next_get,
                    set: next_set,
                },
            ) if get == next_get && set == next_set => Ok(Some(current)),
            _ => Ok(None),
        }
    }

    fn merge(self, current: Descriptor) -> Descriptor {
        let kind = match self.change {
            Change::Generic
            | Change::Data {
                value: None,
                writable: None,
            }
            | Change::Accessor {
                get: None,
                set: None,
            } => current.kind,
            Change::Data { value, writable } => {
                let (old_value, old_writable) = match current.kind {
                    Kind::Data { value, writable } => (value, writable),
                    Kind::Accessor { .. } => (Value::Undefined, false),
                };
                Kind::Data {
                    value: value.unwrap_or(old_value),
                    writable: writable.unwrap_or(old_writable),
                }
            }
            Change::Accessor { get, set } => {
                let (old_get, old_set) = match current.kind {
                    Kind::Data { .. } => (None, None),
                    Kind::Accessor { get, set } => (get, set),
                };
                Kind::Accessor {
                    get: get.unwrap_or(old_get),
                    set: set.unwrap_or(old_set),
                }
            }
        };
        Descriptor {
            configurable: self.configurable.unwrap_or(current.configurable),
            enumerable: self.enumerable.unwrap_or(current.enumerable),
            kind,
        }
    }
}

impl From<Descriptor> for Partial {
    fn from(descriptor: Descriptor) -> Self {
        Self {
            configurable: Some(descriptor.configurable),
            enumerable: Some(descriptor.enumerable),
            change: match descriptor.kind {
                Kind::Data { value, writable } => Change::Data {
                    value: Some(value),
                    writable: Some(writable),
                },
                Kind::Accessor { get, set } => Change::Accessor {
                    get: Some(get),
                    set: Some(set),
                },
            },
        }
    }
}

/// A descriptor cannot mix accessor fields with data fields. If neither
/// field is supplied, the change is generic regardless of the variant.
#[derive(Clone, Copy, Debug, Default)]
pub enum Change {
    #[default]
    Generic,
    Data {
        value: Option<Value>,
        writable: Option<bool>,
    },
    /// `None` leaves the field absent. `Some(None)` sets it to undefined.
    Accessor {
        get: Option<Option<ObjectId>>,
        set: Option<Option<ObjectId>>,
    },
}

/// An array index is a canonical decimal string from "0" through "4294967294".
/// The representation bound limits work to at most ten UTF-16 code units.
pub fn array_index(units: &[u16]) -> Option<u32> {
    if units.len() > 10 || (units.len() > 1 && units.first() == Some(&u16::from(b'0'))) {
        return None;
    }
    if units.is_empty() {
        return None;
    }
    let mut index = 0u32;
    for &unit in units {
        let digit = unit.checked_sub(u16::from(b'0'))?;
        if digit > 9 {
            return None;
        }
        index = index.checked_mul(10)?.checked_add(u32::from(digit))?;
    }
    (index != u32::MAX).then_some(index)
}
