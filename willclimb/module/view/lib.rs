//! Borrowed sections and non-recursive comparisons of WebAssembly recursive types.
#![no_std]
#![forbid(unsafe_code)]

use willclimb_types::{
    Bounds, Composite, Control, Data, Element, Error, Export, Field, Func, Global, HeapType,
    Import, Init, Local, Packed, Span, Table, Type, ValType, get, index,
};

#[derive(Clone, Copy)]
pub struct View<'a> {
    pub bytes: &'a [u8],
    pub funcs: &'a [Func],
    pub globals: &'a [Global],
    pub tables: &'a [Table],
    pub memories: &'a [Bounds],
    pub tags: &'a [u32],
    pub imports: &'a [Import],
    pub exports: &'a [Export],
    pub elements: &'a [Element],
    pub data: &'a [Data],
    pub types: &'a [Type],
    pub start: Option<u32>,
    pub values: &'a [ValType],
    pub fields: &'a [Field],
    pub locals: &'a [Local],
    pub items: &'a [Init],
    pub controls: &'a [(usize, Control)],
}

impl<'a> View<'a> {
    pub fn name(self, span: Span) -> Result<&'a str, Error> {
        core::str::from_utf8(span.slice(self.bytes)?).map_err(|_| Error::Malformed)
    }
    pub fn locals(self, span: Span) -> Result<&'a [Local], Error> {
        span.slice(self.locals)
    }
    pub fn items(self, span: Span) -> Result<&'a [Init], Error> {
        span.slice(self.items)
    }
    pub fn values(self, span: Span) -> Result<&'a [ValType], Error> {
        span.slice(self.values)
    }
    pub fn fields(self, span: Span) -> Result<&'a [Field], Error> {
        span.slice(self.fields)
    }
    pub fn signature(self, ty: u32) -> Result<(&'a [ValType], &'a [ValType]), Error> {
        let Composite::Func { params, results } = get(self.types, ty)?.kind else {
            return Err(Error::Invalid);
        };
        Ok((self.values(params)?, self.values(results)?))
    }
    pub fn control(self, pc: usize) -> Result<Control, Error> {
        let i = self
            .controls
            .binary_search_by_key(&pc, |(at, _)| *at)
            .map_err(|_| Error::Invalid)?;
        Ok(self.controls.get(i).ok_or(Error::Capacity)?.1)
    }
    pub fn top(self, h: HeapType) -> Result<HeapType, Error> {
        Ok(match h {
            HeapType::Type(i) => match get(self.types, i)?.kind {
                Composite::Array(_) | Composite::Struct(_) => HeapType::Any,
                Composite::Func { .. } => HeapType::Func,
            },
            HeapType::Any
            | HeapType::Eq
            | HeapType::Struct
            | HeapType::Array
            | HeapType::None
            | HeapType::I31 => HeapType::Any,
            HeapType::Func | HeapType::NoFunc => HeapType::Func,
            HeapType::Extern | HeapType::NoExtern => HeapType::Extern,
            HeapType::Exn | HeapType::NoExn => HeapType::Exn,
        })
    }

    pub fn matches(self, left: ValType, right: ValType) -> Result<bool, Error> {
        self.subtype(left, self, right, |i, j| self.equivalent(i, j))
    }
    pub fn equivalent(self, i: u32, j: u32) -> bool {
        matches!((get(self.types,i),get(self.types,j)),(Ok(a),Ok(b)) if a.canonical==b.canonical)
    }

    /// The supplied predicate compares the store identities of two defined
    /// types. Supertype edges always point to earlier indices.
    pub fn subtype(
        self,
        left: ValType,
        other: View<'_>,
        right: ValType,
        mut same_type: impl FnMut(u32, u32) -> bool,
    ) -> Result<bool, Error> {
        let (ValType::Ref(a), ValType::Ref(b)) = (left, right) else {
            return Ok(left == right);
        };
        if a.nullable && !b.nullable {
            return Ok(false);
        }
        let mut left = a.heap;
        let right = b.heap;
        if let HeapType::Type(mut i) = left {
            if let HeapType::Type(j) = right {
                loop {
                    let t = get(self.types, i)?;
                    if same_type(i, j) {
                        return Ok(true);
                    }
                    let Some(parent) = t.supertype else {
                        return Ok(false);
                    };
                    if parent >= i {
                        return Err(Error::Invalid);
                    }
                    i = parent;
                }
            }
            left = match get(self.types, i)?.kind {
                Composite::Array(_) => HeapType::Array,
                Composite::Struct(_) => HeapType::Struct,
                Composite::Func { .. } => HeapType::Func,
            };
        }
        if matches!(
            left,
            HeapType::None | HeapType::NoExtern | HeapType::NoExn | HeapType::NoFunc
        ) {
            return Ok(self.top(left)? == other.top(right)?);
        }
        Ok(left == right
            || matches!(
                (left, right),
                (HeapType::Eq, HeapType::Any)
                    | (
                        HeapType::I31 | HeapType::Struct | HeapType::Array,
                        HeapType::Eq | HeapType::Any
                    )
            ))
    }

    pub fn group_cost(self, group: Span) -> Result<usize, Error> {
        let t = self.types.get(group.start).ok_or(Error::Invalid)?;
        if group == t.group {
            Ok(t.cost)
        } else {
            Err(Error::Invalid)
        }
    }

    /// Compare tied recursive types without unfolding. Within the group,
    /// references use relative indices. Earlier groups already have stable
    /// identities supplied by the module validator or by the linking store.
    pub fn group_matches(
        self,
        group: Span,
        other: View<'_>,
        other_group: Span,
        mut prior_eq: impl FnMut(u32, u32) -> bool,
    ) -> Result<bool, Error> {
        if group.len != other_group.len {
            return Ok(false);
        }
        let first = index(group.start)?;
        let other_first = index(other_group.start)?;
        let mut eq = |x: u32, y: u32| match (x.checked_sub(first), y.checked_sub(other_first)) {
            (Some(i), Some(j)) => i == j,
            (None, None) => prior_eq(x, y),
            _ => false,
        };
        for (a, b) in group
            .slice(self.types)?
            .iter()
            .zip(other_group.slice(other.types)?)
        {
            if a.final_ != b.final_ {
                return Ok(false);
            }
            let supers = match (a.supertype, b.supertype) {
                (None, None) => true,
                (Some(x), Some(y)) => eq(x, y),
                _ => false,
            };
            if !supers {
                return Ok(false);
            }
            let same = match (a.kind, b.kind) {
                (Composite::Struct(x), Composite::Struct(y)) => {
                    x.len == y.len
                        && self
                            .fields(x)?
                            .iter()
                            .zip(other.fields(y)?)
                            .all(|(&a, &b)| same_field(a, b, &mut eq))
                }
                (Composite::Array(x), Composite::Array(y)) => same_field(x, y, &mut eq),
                (
                    Composite::Func {
                        params: p,
                        results: r,
                    },
                    Composite::Func {
                        params: q,
                        results: s,
                    },
                ) => {
                    p.len == q.len
                        && r.len == s.len
                        && self
                            .values(p)?
                            .iter()
                            .chain(self.values(r)?)
                            .zip(other.values(q)?.iter().chain(other.values(s)?))
                            .all(|(&a, &b)| same_value(a, b, &mut eq))
                }
                _ => false,
            };
            if !same {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn same_field(a: Field, b: Field, eq: &mut impl FnMut(u32, u32) -> bool) -> bool {
    a.mutable == b.mutable
        && match (a.ty, b.ty) {
            (Packed::Value(x), Packed::Value(y)) => same_value(x, y, eq),
            _ => a.ty == b.ty,
        }
}

fn same_value(a: ValType, b: ValType, eq: &mut impl FnMut(u32, u32) -> bool) -> bool {
    if let (ValType::Ref(x), ValType::Ref(y)) = (a, b)
        && let (HeapType::Type(i), HeapType::Type(j)) = (x.heap, y.heap)
    {
        return x.nullable == y.nullable && eq(i, j);
    }
    a == b
}
