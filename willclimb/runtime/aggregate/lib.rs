//! WebAssembly GC structures and arrays. Objects have stable store-local
//! indices. Their packed fields occupy disjoint ranges in a flat buffer.
#![no_std]
#![forbid(unsafe_code)]

use core::ops::Range;

use willclimb_memory::{address, range, unpack, width, zero};
use willclimb_task::{Error, Host, List, Task, add, ix, mul, sub};
use willclimb_types::{
    Composite, Field, Immediate, Instruction, Opcode, Packed, Span, get, opcode as op,
};
use willclimb_value::{Reference, Trap, Value};
use willclimb_view::View;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Object {
    pub owner: usize,
    pub ty: u32,
    pub fields: Span,
}

impl Object {
    fn range(self, start: usize, count: usize) -> Result<Range<usize>, Error> {
        let local = range(start, count, self.fields.len, Trap::ArrayBounds)?;
        Ok(add(self.fields.start, local.start)?..add(self.fields.start, local.end)?)
    }
}

pub struct Context<'a> {
    pub owner: usize,
    pub view: View<'a>,
    pub data: &'a [u8],
    pub elem: &'a [Value],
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
            op::ARRAY_NEW_DATA | op::ARRAY_INIT_DATA => {
                let n = mul(count, width(ty)?)?;
                let span = range(start, n, self.data.len(), Trap::MemoryBounds)?;
                Ok(Source::Bytes(
                    ty,
                    self.data.get(span).ok_or(Error::InvalidState)?,
                ))
            }
            op::ARRAY_NEW_ELEM | op::ARRAY_INIT_ELEM => {
                let span = range(start, count, self.elem.len(), Trap::TableBounds)?;
                Ok(Source::Values(
                    ty,
                    self.elem.get(span).ok_or(Error::InvalidState)?,
                ))
            }
            _ => Err(Error::InvalidState),
        }
    }
}

#[derive(Clone, Copy)]
enum ObjectKind {
    Struct,
    Array,
}

pub struct Heap<H: Host> {
    pub objects: List<H, Object>,
    pub cells: List<H, Value>,
}

impl<H> Heap<H>
where
    H: Host,
{
    pub fn new(host: &H) -> Self {
        Self {
            objects: List::new(host),
            cells: List::new(host),
        }
    }

    fn object(&self, value: Value, kind: ObjectKind) -> Result<Object, Error> {
        let reference = value.reference()?;
        if reference == Reference::Null {
            return Err(Trap::Null.into());
        }
        match (reference, kind) {
            (Reference::Struct(i), ObjectKind::Struct)
            | (Reference::Array(i), ObjectKind::Array) => self.objects.get(i),
            _ => Err(Error::InvalidState),
        }
    }

    pub async fn execute(
        &mut self,
        task: &mut Task<'_, H>,
        stack: &mut List<H, Value>,
        ins: Instruction,
        context: Context<'_>,
    ) -> Result<(), Error> {
        if ins.op == op::ARRAY_LEN {
            let n = self.object(stack.pop()?, ObjectKind::Array)?.fields.len;
            let n = u32::try_from(n).map_err(|_| Error::InvalidState)?;
            return stack.put(Value::I32(n.cast_signed()));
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
                        let start = if ins.op == op::STRUCT_NEW {
                            sub(stack.count(), n)?
                        } else {
                            stack.count()
                        };
                        let inputs = if ins.op == op::STRUCT_NEW {
                            Some(stack.read().get(start..).ok_or(Error::InvalidState)?)
                        } else {
                            None
                        };
                        let id = self
                            .allocate(task, context.owner, ty, n, Source::Struct(fields, inputs))
                            .await?;
                        stack.truncate(start);
                        Value::Ref(Reference::Struct(id))
                    }
                    op::STRUCT_GET | op::STRUCT_GET_S | op::STRUCT_GET_U | op::STRUCT_SET => {
                        let field = get(fields, i)?;
                        let value = if ins.op == op::STRUCT_SET {
                            Some(stack.pop()?)
                        } else {
                            None
                        };
                        let object = self.object(stack.pop()?, ObjectKind::Struct)?;
                        let at = object.range(ix(i)?, 1)?.start;
                        if let Some(x) = value {
                            *self.cells.edit(at)? = packed(x, field.ty)?;
                            return Ok(());
                        }
                        read_field(self.cells.get(at)?, field.ty, ins.op)?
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
                        address(stack.pop()?)?
                    };
                    let mut kept = None;
                    let source = match ins.op {
                        op::ARRAY_NEW => Source::Repeat(packed(stack.pop()?, field.ty)?),
                        op::ARRAY_NEW_DEFAULT => Source::Repeat(zero(field.ty.unpack())),
                        op::ARRAY_NEW_FIXED => {
                            let start = sub(stack.count(), n)?;
                            kept = Some(start);
                            Source::Values(
                                field.ty,
                                stack.read().get(start..).ok_or(Error::InvalidState)?,
                            )
                        }
                        _ => context.segment(field.ty, ins.op, address(stack.pop()?)?, n)?,
                    };
                    let id = self.allocate(task, context.owner, ty, n, source).await?;
                    if let Some(start) = kept {
                        stack.truncate(start);
                    }
                    Value::Ref(Reference::Array(id))
                }
                op::ARRAY_GET | op::ARRAY_GET_S | op::ARRAY_GET_U | op::ARRAY_SET => {
                    let value = if ins.op == op::ARRAY_SET {
                        Some(stack.pop()?)
                    } else {
                        None
                    };
                    let index = address(stack.pop()?)?;
                    let object = self.object(stack.pop()?, ObjectKind::Array)?;
                    let at = object.range(index, 1)?.start;
                    if let Some(x) = value {
                        *self.cells.edit(at)? = packed(x, field.ty)?;
                        return Ok(());
                    }
                    read_field(self.cells.get(at)?, field.ty, ins.op)?
                }
                op::ARRAY_FILL | op::ARRAY_COPY | op::ARRAY_INIT_DATA | op::ARRAY_INIT_ELEM => {
                    return self.bulk(task, stack, ins.op, field.ty, &context).await;
                }
                _ => return Err(Error::InvalidState),
            },
            Composite::Func { .. } => return Err(Error::InvalidState),
        };
        stack.push(task, result).await
    }

    async fn allocate(
        &mut self,
        task: &mut Task<'_, H>,
        owner: usize,
        ty: u32,
        len: usize,
        source: Source<'_>,
    ) -> Result<usize, Error> {
        task.charge(len).await?;
        self.objects.room(task, 1).await?;
        self.cells.room(task, len).await?;
        let fields = Span {
            start: self.cells.count(),
            len,
        };
        for i in 0..len {
            task.check()?;
            self.cells.put(source.at(i)?)?;
        }
        let id = self.objects.count();
        self.objects.put(Object { owner, ty, fields })?;
        Ok(id)
    }

    /// Check all guest ranges before writing. A zero-length operation
    /// still checks its source and destination, even after segment drop.
    async fn bulk(
        &mut self,
        task: &mut Task<'_, H>,
        stack: &mut List<H, Value>,
        op: Opcode,
        ty: Packed,
        context: &Context<'_>,
    ) -> Result<(), Error> {
        let count = address(stack.pop()?)?;
        let operand = stack.pop()?;
        let source = if op == op::ARRAY_COPY {
            Some(self.object(stack.pop()?, ObjectKind::Array)?)
        } else {
            None
        };
        let start = address(stack.pop()?)?;
        let dest = self
            .object(stack.pop()?, ObjectKind::Array)?
            .range(start, count)?;
        if let Some(array) = source {
            let mut src = array.range(address(operand)?, count)?;
            task.charge(count).await?;
            // If the ranges overlap, no write may destroy a later read.
            if dest.start > src.start {
                for to in dest.rev() {
                    task.check()?;
                    let from = src.next_back().ok_or(Error::InvalidState)?;
                    *self.cells.edit(to)? = self.cells.get(from)?;
                }
            } else {
                for (to, from) in dest.zip(src) {
                    task.check()?;
                    *self.cells.edit(to)? = self.cells.get(from)?;
                }
            }
        } else {
            let source = if op == op::ARRAY_FILL {
                Source::Repeat(packed(operand, ty)?)
            } else {
                context.segment(ty, op, address(operand)?, count)?
            };
            task.charge(count).await?;
            for (i, to) in dest.enumerate() {
                task.check()?;
                *self.cells.edit(to)? = source.at(i)?;
            }
        }
        Ok(())
    }
}

enum Source<'a> {
    Struct(&'a [Field], Option<&'a [Value]>),
    Repeat(Value),
    Values(Packed, &'a [Value]),
    Bytes(Packed, &'a [u8]),
}

impl Source<'_> {
    fn at(&self, i: usize) -> Result<Value, Error> {
        match *self {
            Self::Struct(fields, inputs) => {
                let ty = fields.get(i).ok_or(Error::InvalidState)?.ty;
                if let Some(values) = inputs {
                    packed(*values.get(i).ok_or(Error::InvalidState)?, ty)
                } else {
                    Ok(zero(ty.unpack()))
                }
            }
            Self::Repeat(value) => Ok(value),
            Self::Values(ty, values) => packed(*values.get(i).ok_or(Error::InvalidState)?, ty),
            Self::Bytes(ty, bytes) => {
                let offset = mul(i, width(ty)?)?;
                Ok(unpack(bytes.get(offset..).ok_or(Error::InvalidState)?, ty)?)
            }
        }
    }
}

// Writes keep only the low bits. Signed readers extend them on demand.
fn packed(value: Value, ty: Packed) -> Result<Value, Error> {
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
