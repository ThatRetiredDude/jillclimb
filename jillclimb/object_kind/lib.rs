//! Flat object internal slots shared by the heap and the interpreter.
#![no_std]
#![forbid(unsafe_code)]

use intrinsic::Builtin;
use jobs::{Function, Promise};
use value::{BigIntId, ObjectId, StringId, SymbolId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ObjectKind {
    Ordinary,
    Arguments {
        mapped: bool,
    },
    Array {
        length: u32,
        writable: bool,
    },
    Builtin(Builtin),
    ArrayIterator {
        array: Option<ObjectId>,
        index: usize,
        kind: ArrayIteration,
    },
    Function {
        program: u32,
        function: u32,
        environment: u32,
    },
    Boolean(bool),
    Number(f64),
    BigInt(BigIntId),
    String(StringId),
    Symbol(SymbolId),
    StringIterator {
        string: StringId,
        index: usize,
    },
    Date(f64),
    RegExp {
        source: StringId,
        flags: StringId,
    },
    Segmenter {
        granularity: StringId,
        locale: StringId,
    },
    Segments {
        segmenter: ObjectId,
        input: StringId,
    },
    SegmentIterator {
        segments: ObjectId,
        index: usize,
    },
    RawJson,
    Error,
    Promise(Promise),
    PromiseFunction(Function),
}

impl ObjectKind {
    pub const fn is_callable(self) -> bool {
        matches!(
            self,
            Self::Builtin(_) | Self::Function { .. } | Self::PromiseFunction(_)
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArrayIteration {
    Key,
    Value,
    Entry,
}
