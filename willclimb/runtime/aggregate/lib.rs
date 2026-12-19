//! WebAssembly GC structures and arrays. Objects have stable store-local
//! indices. Their packed fields occupy disjoint ranges in a flat buffer.
#![no_std]
#![forbid(unsafe_code)]

// Only cells admitted against a GC field can be issued for an object.
#[expect(
    clippy::inline_modules,
    reason = "enforce privacy in a single-source crate"
)]
mod fields {
    use willclimb_types::HeapType;

    use super::{
        Composite, Field, NullableRef, Packed, RecordCell, Reference, Type, ValType, Value, get,
    };

    /// Only the admitting layout can issue metadata, including for empty objects.
    #[derive(Clone, Copy)]
    pub struct Declaration {
        pub(super) owner: usize,
        pub(super) ty: u32,
        pub(super) kind: super::ObjectKind,
    }

    pub struct Stored(RecordCell);

    impl Stored {
        #[inline]
        pub(super) fn new(types: &[Type], field: Field, value: Value) -> Option<Self> {
            let cell = match (field.ty, value) {
                (Packed::I8, Value::I32(x)) => RecordCell::Byte(u8::try_from(x).ok()?),
                (Packed::I16, Value::I32(x)) => RecordCell::Half(u16::try_from(x).ok()?),
                (Packed::Value(ValType::Ref(r)), value)
                    if matches!(
                        r.heap,
                        HeapType::None | HeapType::NoExtern | HeapType::NoFunc | HeapType::NoExn
                    ) =>
                {
                    if !r.nullable || value != Value::Ref(Reference::Null) {
                        return None;
                    }
                    RecordCell::NullOnly
                }
                (Packed::Value(ValType::Ref(r)), value) => {
                    let heap = if let HeapType::Type(i) = r.heap {
                        match get(types, i).ok()?.kind {
                            Composite::Func { .. } => HeapType::Func,
                            Composite::Struct(_) => HeapType::Struct,
                            Composite::Array(_) => HeapType::Array,
                        }
                    } else {
                        r.heap
                    };
                    let reference = NullableRef::new(heap, value)?;
                    if r.nullable {
                        RecordCell::Nullable(reference)
                    } else if let NullableRef::Present(v) = reference {
                        RecordCell::Required(v)
                    } else {
                        return None;
                    }
                }
                (Packed::Value(ValType::I32), Value::I32(x)) => RecordCell::Mutable(Value::I32(x)),
                (Packed::Value(ValType::I64), Value::I64(x)) => RecordCell::Mutable(Value::I64(x)),
                (Packed::Value(ValType::F32), Value::F32(x)) => RecordCell::Mutable(Value::F32(x)),
                (Packed::Value(ValType::F64), Value::F64(x)) => RecordCell::Mutable(Value::F64(x)),
                (Packed::Value(ValType::V128), Value::V128(x)) => {
                    RecordCell::Mutable(Value::V128(x))
                }
                _ => return None,
            };
            Some(Self(if field.mutable {
                cell
            } else {
                RecordCell::Immutable(value)
            }))
        }
    }

    impl From<Stored> for RecordCell {
        #[inline]
        fn from(cell: Stored) -> Self {
            cell.0
        }
    }
}

use core::ops::Range;

use willclimb_memory::{address, range, zero};
use willclimb_task::{
    CapturedRecord, ElementItems, EmptyBuffers, Error, Host, NullableRef, OperandView, RawValues,
    RecordCell, RecordExtent, RecordRead, RecordRows, Records, Task, add, ix, mul, sub,
};
use willclimb_types::{
    Composite, Field, Immediate, Instruction, Opcode, Packed, Span, Type, V128_BYTES, ValType, get,
    opcode as op,
};
use willclimb_value::{EqRef, Reference, Trap, Value};
use willclimb_view::View;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Object {
    pub owner: usize,
    pub ty: u32,
    pub fields: Span,
    kind: ObjectKind,
}

impl Object {
    fn range(self, start: usize, count: usize) -> Result<Range<usize>, Error> {
        let local = range(start, count, self.fields.len, Trap::ArrayBounds)?;
        Ok(add(self.fields.start, local.start)?..add(self.fields.start, local.end)?)
    }
}

impl willclimb_task::RecordHeader for Object {
    type Metadata = fields::Declaration;
    type Cell = fields::Stored;

    fn from_parts(declaration: Self::Metadata, fields: Span) -> Self {
        Self {
            owner: declaration.owner,
            ty: declaration.ty,
            fields,
            kind: declaration.kind,
        }
    }
}

impl willclimb_task::MutableCells for Object {}

/// A saved object's extent is fixed by its module type for a struct,
/// or by a Wasm length for an array. References may still point forward.
pub struct ObjectLayout<'a> {
    owner: usize,
    ty: u32,
    types: &'a [Type],
    fields: Fields<'a>,
}

impl<'a> ObjectLayout<'a> {
    pub fn decode(owner: usize, view: View<'a>, ty: u32, len: usize) -> Option<Self> {
        u32::try_from(len).ok()?;
        let fields = match get(view.types, ty).ok()?.kind {
            Composite::Struct(span) if span.len == len => Fields::Struct(view.fields(span).ok()?),
            Composite::Array(field) => Fields::Array(field, len),
            Composite::Struct(_) | Composite::Func { .. } => return None,
        };
        Some(Self {
            owner,
            ty,
            types: view.types,
            fields,
        })
    }

    pub fn field(&self, index: usize) -> Option<Field> {
        match self.fields {
            Fields::Struct(fields) => fields.get(index).copied(),
            Fields::Array(ty, len) => (index < len).then_some(ty),
        }
    }

    const fn len(&self) -> usize {
        match self.fields {
            Fields::Struct(fields) => fields.len(),
            Fields::Array(_, len) => len,
        }
    }
}

enum Fields<'a> {
    Struct(&'a [Field]),
    Array(Field, usize),
}

pub struct Context<'a> {
    pub owner: usize,
    pub view: View<'a>,
    pub data: &'a [u8],
    pub elem: ElementItems<'a>,
}

impl<'a> Context<'a> {
    fn segment(
        &self,
        ty: Packed,
        op: Opcode,
        start: usize,
        count: usize,
    ) -> Result<Source<'a>, Error> {
        match op {
            op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA => Source::data(self.data, ty, start, count),
            op::ARRAY_NEW_ELEM | op::ARRAY_INIT_ELEM => {
                let span = range(start, count, self.elem.len(), Trap::TableBounds)?;
                Ok(Source::Elements(ty, self.elem.slice(span)?))
            }
            _ => Err(Error::InvalidState),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ObjectKind {
    Struct,
    Array,
}

pub struct Heap<H: Host> {
    records: Records<H, Object>,
}

impl<H: Host> Heap<H> {
    pub fn new(host: &H) -> Self {
        Self::empty(&EmptyBuffers::new(host))
    }

    pub fn empty(source: &EmptyBuffers<'_, H>) -> Self {
        Self {
            records: Records::empty(source),
        }
    }
    pub const fn objects(&self) -> &RecordRows<H, Object> {
        self.records.rows()
    }
    pub fn capture<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        check_peer: &mut dyn FnMut() -> Result<(), Error>,
    ) -> Result<
        impl ExactSizeIterator<Item = Result<CapturedRecord<'v, Object>, Error>> + use<'v, H>,
        Error,
    > {
        self.records.capture(task, check_peer)
    }
    pub fn cell(&self, task: &Task<'_, H>, at: usize) -> Result<Value, Error> {
        self.records.cell(task, at)
    }
    pub fn cells<'v>(&'v self, task: &'v Task<'_, H>) -> Result<RawValues<'v>, Error> {
        self.records.cells(task)
    }
    pub const fn capacity(&self, extent: RecordExtent) -> usize {
        self.records.capacity(extent)
    }

    pub fn reserve(
        &mut self,
        task: &mut Task<'_, H>,
        capacity: usize,
        extent: RecordExtent,
    ) -> impl Future<Output = Result<(), Error>> {
        self.records.reserve(task, capacity, extent)
    }

    pub fn array<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        slot: usize,
    ) -> Result<RecordRead<'v, H, Object>, Error> {
        self.object(
            task,
            Value::Ref(Reference::Eq(EqRef::Array(slot))),
            ObjectKind::Array,
        )
    }

    pub fn write_halves(
        &mut self,
        task: &Task<'_, H>,
        slot: usize,
        indices: Range<usize>,
        units: &[u16],
    ) -> Result<(), Error> {
        self.records.edit(task, slot, indices)?.halves(units)
    }

    fn object<'v>(
        &'v self,
        task: &'v Task<'_, H>,
        value: Value,
        kind: ObjectKind,
    ) -> Result<RecordRead<'v, H, Object>, Error> {
        let reference = value.reference()?;
        if reference == Reference::Null {
            return Err(Trap::Null.into());
        }
        match (reference, kind) {
            (Reference::Eq(EqRef::Struct(i)), ObjectKind::Struct)
            | (Reference::Eq(EqRef::Array(i)), ObjectKind::Array) => {
                let object = self.records.select(task, i)?;
                if object.header().kind != kind {
                    return Err(Error::InvalidState);
                }
                Ok(object)
            }
            _ => Err(Error::InvalidState),
        }
    }

    pub async fn execute(
        &mut self,
        task: &mut Task<'_, H>,
        stack: &mut OperandView<H>,
        ins: Instruction,
        context: Context<'_>,
    ) -> Result<(), Error> {
        self.records.check_operands(task, stack)?;
        if ins.op == op::ARRAY_LEN {
            let object = self.object(task, stack.pop(task)?, ObjectKind::Array)?;
            let n = object.header().fields.len;
            let n = u32::try_from(n).map_err(|_| Error::InvalidState)?;
            return stack.put(task, Value::I32(n.cast_signed()));
        }
        let (ty, i) = if let Immediate::U32(ty) = ins.arg {
            (ty, 0)
        } else if let Immediate::Pair(ty, i) = ins.arg {
            (ty, i)
        } else {
            return Err(Error::InvalidState);
        };
        let shape = get(context.view.types, ty)?.kind;
        let result = match shape {
            Composite::Struct(span) => {
                let fields = context.view.fields(span)?;
                match ins.op {
                    op::STRUCT_NEW | op::STRUCT_NEW_DEFAULT => {
                        let n = fields.len();
                        let (start, inputs) = if ins.op == op::STRUCT_NEW {
                            let start = sub(stack.count(), n)?;
                            (start, Some(stack.read_from(task, start)?))
                        } else {
                            (stack.count(), None)
                        };
                        let id = self
                            .allocate(
                                task,
                                ObjectLayout {
                                    owner: context.owner,
                                    types: context.view.types,
                                    ty,
                                    fields: Fields::Struct(fields),
                                },
                                Source::Struct(fields, inputs),
                            )
                            .await?;
                        stack.truncate(task, start)?;
                        Value::Ref(Reference::Eq(EqRef::Struct(id)))
                    }
                    op::STRUCT_GET | op::STRUCT_GET_S | op::STRUCT_GET_U | op::STRUCT_SET => {
                        let field = get(fields, i)?;
                        let value = if ins.op == op::STRUCT_SET {
                            Some(stack.pop(task)?)
                        } else {
                            None
                        };
                        let object = self.object(task, stack.pop(task)?, ObjectKind::Struct)?;
                        let slot = object.slot();
                        let at = object.header().range(ix(i)?, 1)?;
                        if let Some(x) = value {
                            self.records
                                .edit(task, slot, at)?
                                .fill_with(|_| packed(x, field.ty))?;
                            return Ok(());
                        }
                        read_field(object.field(at.start)?, field.ty, ins.op)?
                    }
                    _ => return Err(Error::InvalidState),
                }
            }
            Composite::Array(field) => match ins.op {
                op::ARRAY_NEW
                | op::ARRAY_NEW_DEFAULT
                | op::ARRAY_NEW_FIXED
                | op::ARRAY_NEW_DATA
                | op::ARRAY_NEW_ELEM => {
                    let n = if ins.op == op::ARRAY_NEW_FIXED {
                        ix(i)?
                    } else {
                        address(stack.pop(task)?)?
                    };
                    let mut kept = None;
                    let source = match ins.op {
                        op::ARRAY_NEW => Source::Repeat(n, packed(stack.pop(task)?, field.ty)?),
                        op::ARRAY_NEW_DEFAULT => Source::Repeat(n, zero(field.ty.unpack())),
                        op::ARRAY_NEW_FIXED => {
                            let start = sub(stack.count(), n)?;
                            kept = Some(start);
                            Source::Values(field.ty, stack.read_from(task, start)?)
                        }
                        _ => context.segment(field.ty, ins.op, address(stack.pop(task)?)?, n)?,
                    };
                    let id = self
                        .allocate(
                            task,
                            ObjectLayout {
                                owner: context.owner,
                                types: context.view.types,
                                ty,
                                fields: Fields::Array(field, n),
                            },
                            source,
                        )
                        .await?;
                    if let Some(start) = kept {
                        stack.truncate(task, start)?;
                    }
                    Value::Ref(Reference::Eq(EqRef::Array(id)))
                }
                op::ARRAY_GET | op::ARRAY_GET_S | op::ARRAY_GET_U | op::ARRAY_SET => {
                    let value = if ins.op == op::ARRAY_SET {
                        Some(stack.pop(task)?)
                    } else {
                        None
                    };
                    let index = address(stack.pop(task)?)?;
                    let object = self.object(task, stack.pop(task)?, ObjectKind::Array)?;
                    let slot = object.slot();
                    let at = object.header().range(index, 1)?;
                    if let Some(x) = value {
                        self.records
                            .edit(task, slot, at)?
                            .fill_with(|_| packed(x, field.ty))?;
                        return Ok(());
                    }
                    read_field(object.field(at.start)?, field.ty, ins.op)?
                }
                op::ARRAY_FILL | op::ARRAY_COPY | op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM => {
                    return self.bulk(task, stack, ins.op, field.ty, &context).await;
                }
                _ => return Err(Error::InvalidState),
            },
            Composite::Func { .. } => return Err(Error::InvalidState),
        };
        stack.push(task, result).await?;
        Ok(())
    }

    async fn allocate(
        &mut self,
        task: &mut Task<'_, H>,
        layout: ObjectLayout<'_>,
        source: Source<'_>,
    ) -> Result<usize, Error> {
        let len = source.len();
        task.charge(len).await?;
        self.records.room_for_row(task).await?;
        self.records.room_for_cells(task, len).await?;
        self.append(task, &layout, Error::InvalidState, |task, i| {
            task.check()?;
            source.at(i)
        })
    }

    /// Append into reserved storage. Only the heap chooses the field range.
    /// Check storage representations before reading more records. Forward
    /// references still require whole-store verification. Failed appends
    /// retain capacity but publish no cells.
    pub fn append<'h, E>(
        &mut self,
        task: &mut Task<'h, H>,
        layout: &ObjectLayout<'_>,
        invalid: E,
        mut read: impl FnMut(&Task<'h, H>, usize) -> Result<Value, E>,
    ) -> Result<usize, E>
    where
        E: Copy + From<Error>,
    {
        let (id, _) = task.record(
            &mut self.records,
            layout.len(),
            move |task, i| {
                let field = layout.field(i).ok_or(Error::InvalidState)?;
                let value = read(task, i)?;
                fields::Stored::new(layout.types, field, value).ok_or(invalid)
            },
            fields::Declaration {
                owner: layout.owner,
                ty: layout.ty,
                kind: match layout.fields {
                    Fields::Struct(_) => ObjectKind::Struct,
                    Fields::Array(..) => ObjectKind::Array,
                },
            },
        )?;
        Ok(id)
    }

    /// Check all guest ranges before writing. A zero-length operation
    /// still checks its source and destination, even after segment drop.
    async fn bulk(
        &mut self,
        task: &mut Task<'_, H>,
        stack: &mut OperandView<H>,
        op: Opcode,
        ty: Packed,
        context: &Context<'_>,
    ) -> Result<(), Error> {
        let count = address(stack.pop(task)?)?;
        let operand = stack.pop(task)?;
        let source = if op == op::ARRAY_COPY {
            let array = self.object(task, stack.pop(task)?, ObjectKind::Array)?;
            Some((array.slot(), *array.header()))
        } else {
            None
        };
        let start = address(stack.pop(task)?)?;
        let object = self.object(task, stack.pop(task)?, ObjectKind::Array)?;
        let slot = object.slot();
        let dest = object.header().range(start, count)?;
        if let Some((source_slot, array)) = source {
            let src = array.range(address(operand)?, count)?;
            task.charge(count).await?;
            if count != 0 {
                self.records
                    .edit(task, slot, dest)?
                    .copy(source_slot, src)?;
            }
        } else {
            let source = if op == op::ARRAY_FILL {
                Source::Repeat(count, packed(operand, ty)?)
            } else {
                context.segment(ty, op, address(operand)?, count)?
            };
            task.charge(count).await?;
            if count != 0 {
                if let Source::Elements(_, items) = source {
                    items.check()?;
                }
                self.records
                    .edit(task, slot, dest)?
                    .fill_with(|i| source.at(i))?;
            }
        }
        Ok(())
    }
}

enum Source<'a> {
    Struct(&'a [Field], Option<RawValues<'a>>),
    Repeat(usize, Value),
    Values(Packed, RawValues<'a>),
    Elements(Packed, ElementItems<'a>),
    I8(&'a [[u8; size_of::<u8>()]]),
    I16(&'a [[u8; size_of::<u16>()]]),
    I32(&'a [[u8; size_of::<i32>()]]),
    F32(&'a [[u8; size_of::<u32>()]]),
    I64(&'a [[u8; size_of::<i64>()]]),
    F64(&'a [[u8; size_of::<u64>()]]),
    V128(&'a [[u8; V128_BYTES]]),
}

impl<'a> Source<'a> {
    /// Check the byte range once, then borrow complete little-endian words.
    /// There is no byte representation for references, even in empty arrays.
    fn data(bytes: &'a [u8], ty: Packed, start: usize, count: usize) -> Result<Self, Error> {
        Ok(match ty {
            Packed::I8 => Self::I8(words(bytes, start, count)?),
            Packed::I16 => Self::I16(words(bytes, start, count)?),
            Packed::Value(ValType::I32) => Self::I32(words(bytes, start, count)?),
            Packed::Value(ValType::F32) => Self::F32(words(bytes, start, count)?),
            Packed::Value(ValType::I64) => Self::I64(words(bytes, start, count)?),
            Packed::Value(ValType::F64) => Self::F64(words(bytes, start, count)?),
            Packed::Value(ValType::V128) => Self::V128(words(bytes, start, count)?),
            Packed::Value(ValType::Ref(_)) => return Err(Error::InvalidState),
        })
    }

    const fn len(&self) -> usize {
        match *self {
            Self::Struct(fields, _) => fields.len(),
            Self::Repeat(n, _) => n,
            Self::Values(_, values) => values.len(),
            Self::Elements(_, items) => items.len(),
            Self::I8(words) => words.len(),
            Self::I16(words) => words.len(),
            Self::I32(words) | Self::F32(words) => words.len(),
            Self::I64(words) | Self::F64(words) => words.len(),
            Self::V128(words) => words.len(),
        }
    }

    fn at(&self, i: usize) -> Result<Value, Error> {
        match *self {
            Self::Struct(fields, inputs) => {
                let ty = fields.get(i).ok_or(Error::InvalidState)?.ty;
                if let Some(values) = inputs {
                    packed(values.get(i).ok_or(Error::InvalidState)?, ty)
                } else {
                    Ok(zero(ty.unpack()))
                }
            }
            Self::Repeat(_, value) => Ok(value),
            Self::Elements(ty, items) => packed(items.at(i)?, ty),
            Self::Values(ty, values) => packed(values.get(i).ok_or(Error::InvalidState)?, ty),
            Self::I8(words) => Ok(Value::I32(i32::from(u8::from_le_bytes(word(words, i)?)))),
            Self::I16(words) => Ok(Value::I32(i32::from(u16::from_le_bytes(word(words, i)?)))),
            Self::I32(words) => Ok(Value::I32(i32::from_le_bytes(word(words, i)?))),
            Self::F32(words) => Ok(Value::F32(u32::from_le_bytes(word(words, i)?))),
            Self::I64(words) => Ok(Value::I64(i64::from_le_bytes(word(words, i)?))),
            Self::F64(words) => Ok(Value::F64(u64::from_le_bytes(word(words, i)?))),
            Self::V128(words) => Ok(Value::V128(word(words, i)?)),
        }
    }
}

fn words<const N: usize>(bytes: &[u8], start: usize, count: usize) -> Result<&[[u8; N]], Error> {
    let span = range(start, mul(count, N)?, bytes.len(), Trap::MemoryBounds)?;
    let bytes = bytes.get(span).ok_or(Error::InvalidState)?;
    Ok(bytes.as_chunks().0)
}

fn word<const N: usize>(words: &[[u8; N]], i: usize) -> Result<[u8; N], Error> {
    words.get(i).copied().ok_or(Error::InvalidState)
}

// Writes keep only the low bits. Signed readers extend them on demand.
pub fn packed(value: Value, ty: Packed) -> Result<Value, Error> {
    match ty {
        Packed::I8 => Ok(Value::I32(value.i32()? & i32::from(u8::MAX))),
        Packed::I16 => Ok(Value::I32(value.i32()? & i32::from(u16::MAX))),
        Packed::Value(_) => Ok(value),
    }
}

fn read_field(value: Value, ty: Packed, op: Opcode) -> Result<Value, Error> {
    if !matches!(op, op::STRUCT_GET_S | op::ARRAY_GET_S) {
        return packed(value, ty);
    }
    let shift = match ty {
        Packed::I8 => i32::BITS - i8::BITS,
        Packed::I16 => i32::BITS - i16::BITS,
        Packed::Value(_) => return Ok(value),
    };
    Ok(Value::I32((value.i32()? << shift) >> shift))
}
