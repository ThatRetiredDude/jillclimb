//! Borrowed sections and non-recursive comparisons of WebAssembly recursive types.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use willclimb_types::{
    Composite, Control, Data, Element, Error, Export, Field, Func, Global, HeapType, Import, Init,
    Local, Memory, Packed, Span, Table, Type, ValType, get, index,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct View<'a> {
    pub bytes: &'a [u8],
    pub funcs: &'a [Func],
    pub globals: &'a [Global],
    pub tables: &'a [Table],
    pub memories: &'a [Memory],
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
    pub fn control(self, pc: usize) -> Result<willclimb_types::BranchTargets, Error> {
        let i = self
            .controls
            .binary_search_by_key(&pc, |(at, _)| *at)
            .map_err(|_| Error::Invalid)?;
        self.controls.get(i).ok_or(Error::Capacity)?.1.targets()
    }
    pub fn top(self, h: HeapType) -> Result<HeapType, Error> {
        Self::hierarchy(self.types, h)
    }

    pub fn hierarchy(types: &[Type], h: HeapType) -> Result<HeapType, Error> {
        Ok(match h {
            HeapType::Type(i) => match get(types, i)?.kind {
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
        self.subtype(left, self, right, |i, j| Ok(self.equivalent(i, j)))
    }
    pub fn equivalent(self, i: u32, j: u32) -> bool {
        matches!((get(self.types,i),get(self.types,j)),(Ok(a),Ok(b)) if a.canonical==b.canonical)
    }

    /// The supplied predicate compares the store identities of two defined
    /// types. Supertype edges always point to earlier indices.
    pub fn subtype<E>(
        self,
        left: ValType,
        other: View<'_>,
        right: ValType,
        mut same_type: impl FnMut(u32, u32) -> Result<bool, E>,
    ) -> Result<bool, E>
    where
        E: From<Error>,
    {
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
                    if same_type(i, j)? {
                        return Ok(true);
                    }
                    let Some(parent) = t.inheritance.parent() else {
                        return Ok(false);
                    };
                    if parent >= i {
                        return Err(Error::Invalid.into());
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
        let last = group.slice(self.types)?.last().ok_or(Error::Invalid)?;
        if group == last.group {
            willclimb_types::size(last.group_bytes.get())
        } else {
            Err(Error::Invalid)
        }
    }

    /// Compare tied recursive types without unfolding. The module
    /// validator only needs equality; linking also needs a total order.
    pub fn group_matches(
        self,
        group: Span,
        other: View<'_>,
        other_group: Span,
        mut prior_eq: impl FnMut(u32, u32) -> bool,
    ) -> Result<bool, Error> {
        self.group_order(group, other, other_group, |i, j| {
            Ok(if prior_eq(i, j) {
                Ordering::Equal
            } else {
                Ordering::Less
            })
        })
        .map(Ordering::is_eq)
    }

    /// Within a recursive group, references use relative indices. Earlier
    /// groups already have canonical identities supplied by the caller.
    pub fn group_order<E>(
        self,
        group: Span,
        other: View<'_>,
        other_group: Span,
        mut prior: impl FnMut(u32, u32) -> Result<Ordering, E>,
    ) -> Result<Ordering, E>
    where
        E: From<Error>,
    {
        let length = group.len.cmp(&other_group.len);
        if length != Ordering::Equal {
            return Ok(length);
        }
        let first = index(group.start)?;
        let other_first = index(other_group.start)?;
        let mut compare = |x: u32, y: u32| match (x.checked_sub(first), y.checked_sub(other_first))
        {
            (Some(i), Some(j)) => Ok(i.cmp(&j)),
            (None, None) => prior(x, y),
            (None, Some(_)) => Ok(Ordering::Less),
            (Some(_), None) => Ok(Ordering::Greater),
        };
        for (a, b) in group
            .slice(self.types)?
            .iter()
            .zip(other_group.slice(other.types)?)
        {
            let flags = a.inheritance.is_final().cmp(&b.inheritance.is_final());
            if flags != Ordering::Equal {
                return Ok(flags);
            }
            let supers = match (a.inheritance.parent(), b.inheritance.parent()) {
                (Some(x), Some(y)) => compare(x, y)?,
                (x, y) => x.cmp(&y),
            };
            if supers != Ordering::Equal {
                return Ok(supers);
            }
            let order = match (a.kind, b.kind) {
                (Composite::Struct(x), Composite::Struct(y)) => {
                    if x.len != y.len {
                        return Ok(x.len.cmp(&y.len));
                    }
                    for (&a, &b) in self.fields(x)?.iter().zip(other.fields(y)?) {
                        let order = field_order(a, b, &mut compare)?;
                        if order != Ordering::Equal {
                            return Ok(order);
                        }
                    }
                    Ordering::Equal
                }
                (Composite::Array(x), Composite::Array(y)) => field_order(x, y, &mut compare)?,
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
                    let lengths = (p.len, r.len).cmp(&(q.len, s.len));
                    if lengths != Ordering::Equal {
                        return Ok(lengths);
                    }
                    for (&a, &b) in self
                        .values(p)?
                        .iter()
                        .chain(self.values(r)?)
                        .zip(other.values(q)?.iter().chain(other.values(s)?))
                    {
                        let order = value_order(a, b, &mut compare)?;
                        if order != Ordering::Equal {
                            return Ok(order);
                        }
                    }
                    Ordering::Equal
                }
                (Composite::Func { .. }, _) | (Composite::Array(_), Composite::Struct(_)) => {
                    Ordering::Less
                }
                (_, Composite::Func { .. }) | (Composite::Struct(_), Composite::Array(_)) => {
                    Ordering::Greater
                }
            };
            if order != Ordering::Equal {
                return Ok(order);
            }
        }
        Ok(Ordering::Equal)
    }
}

fn field_order<E>(
    a: Field,
    b: Field,
    compare: &mut impl FnMut(u32, u32) -> Result<Ordering, E>,
) -> Result<Ordering, E> {
    if a.mutable != b.mutable {
        return Ok(a.mutable.cmp(&b.mutable));
    }
    match (a.ty, b.ty) {
        (Packed::Value(x), Packed::Value(y)) => value_order(x, y, compare),
        _ => Ok(a.ty.cmp(&b.ty)),
    }
}

fn value_order<E>(
    a: ValType,
    b: ValType,
    compare: &mut impl FnMut(u32, u32) -> Result<Ordering, E>,
) -> Result<Ordering, E> {
    if let (ValType::Ref(x), ValType::Ref(y)) = (a, b)
        && x.nullable == y.nullable
        && let (HeapType::Type(i), HeapType::Type(j)) = (x.heap, y.heap)
    {
        return compare(i, j);
    }
    Ok(a.cmp(&b))
}
