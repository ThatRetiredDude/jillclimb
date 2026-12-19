//! Typed bytecode records and their private packed encoding.
#![no_std]

/// Declare both directions of the private subopcode encoding together.
macro_rules! operators {
    ($name:ident { $($variant:ident = $tag:literal),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[non_exhaustive]
        pub enum $name {
            $($variant),*
        }

        impl Selector for $name {
            const NAMES: &'static [(&'static str, u8)] = &[$((stringify!($variant), $tag)),*];

            fn encode(self) -> u8 {
                match self {
                    $(Self::$variant => $tag),*
                }
            }

            fn decode(tag: u8) -> Option<Self> {
                match tag {
                    $($tag => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

/// A record tag, ordered words and an optional selector after `;`.
/// Generate both directions from one inventory. Unused storage is always zero.
macro_rules! records {
    (@encode u32, $field:ident) => { $field };
    (@encode $ty:ident, $field:ident) => { $field.0 };
    (@decode u32, $word:expr) => { $word };
    (@decode $ty:ident, $word:expr) => { $ty($word) };
    // Patterns and values use the same padding, including the absent selector.
    (@selector) => { 0 };
    (@selector $extra:ident) => { $extra };
    (@layout) => { None };
    (@layout $extra:ident: $selector:ident) => {
        Some(SelectorLayout {
            name: stringify!($extra),
            is_flag: <$selector as Selector>::IS_FLAG,
            variants: <$selector as Selector>::NAMES,
        })
    };
    (@words 2) => { [0, 0] };
    (@words 2 $a:ident) => { [$a, 0] };
    (@words 2 $a:ident $b:ident) => { [$a, $b] };
    (@words 3) => { [0, 0, 0] };
    (@words 3 $a:ident) => { [$a, 0, 0] };
    (@words 3 $a:ident $b:ident) => { [$a, $b, 0] };
    (@words 3 $a:ident $b:ident $c:ident) => { [$a, $b, $c] };
    ($(#[$doc:meta])* $kind:ident, $count:tt, $($tag:literal => $name:ident $({
        $($field:ident: $ty:ident),* $(; $extra:ident: $selector:ident)?
    })?,)+) => {
        #[derive(Clone, Copy, Eq)]
        #[non_exhaustive]
        $(#[$doc])*
        pub enum $kind {
            $( $name $( { $( $field: $ty, )* $( $extra: $selector, )? } )?, )+
        }

        impl $kind {
            /// Size of the tag inventory, independent of gaps in its numbering.
            pub const VARIANT_COUNT: usize = [$($tag),+].len();
            /// Field names for hosts that unpack persisted records for display.
            pub const LAYOUTS: &'static [RecordLayout] = &[
                $(RecordLayout {
                    name: stringify!($name),
                    tag: $tag,
                    words: &[$($(stringify!($field)),*)?],
                    selector: records!(@layout $( $($extra: $selector)? )?),
                },)+
            ];
            const BYTES: usize = 2 + 4 * $count;

            fn parts(self) -> (u8, u8, [u32; $count]) {
                match self {
                    $( Self::$name $( { $($field,)* $($extra,)? } )? => {
                        $(
                            $( let $field = records!(@encode $ty, $field); )*
                            $( let $extra = $extra.encode(); )?
                        )?
                        (
                            $tag,
                            records!(@selector $( $($extra)? )?),
                            records!(@words $count $( $($field)* )?),
                        )
                    }, )+
                }
            }
        }

        // The tag, selector and words uniquely identify the typed record.
        // Sharing this mapping bounds stack use as the inventory grows.
        impl PartialEq for $kind {
            fn eq(&self, other: &Self) -> bool {
                self.parts() == other.parts()
            }
        }

        // Format one record at a time to bound the stack across opcode additions.
        impl core::fmt::Debug for $kind {
            fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
                match self {
                    $( Self::$name $( { $($field,)* $($extra,)? } )? => {
                        fn display(
                            f: &mut core::fmt::Formatter<'_>,
                            $( $( $field: &$ty, )* $( $extra: &$selector, )? )?
                        ) -> core::fmt::Result {
                            f.debug_struct(stringify!($name))
                                $(
                                    $( .field(stringify!($field), $field) )*
                                    $( .field(stringify!($extra), $extra) )?
                                )?
                                .finish()
                        }
                        display(f, $( $( $field, )* $( $extra, )? )?)
                    }, )+
                }
            }
        }

        impl Encoding for $kind {
            fn encode(self, slot: &mut [u8]) -> Option<()> {
                let [opcode, selector, payload @ ..]: &mut [u8; Self::BYTES] = slot.try_into().ok()?;
                let (tag, extra, words) = self.parts();
                *opcode = tag;
                *selector = extra;
                for (place, word) in payload.as_chunks_mut::<4>().0.iter_mut().zip(&words) {
                    *place = word.to_le_bytes();
                }
                Some(())
            }

            fn decode(slot: &[u8]) -> Option<Self> {
                let [opcode, selector, payload @ ..]: &[u8; Self::BYTES] = slot.try_into().ok()?;
                let mut words = [0; $count];
                for (place, bytes) in words.iter_mut().zip(payload.as_chunks::<4>().0) {
                    *place = u32::from_le_bytes(*bytes);
                }
                match (*opcode, *selector, words) {
                    $( (
                        $tag,
                        records!(@selector $( $($extra)? )?),
                        records!(@words $count $( $($field)* )?),
                    ) => Some(Self::$name $( {
                        $( $field: records!(@decode $ty, $field), )*
                        $( $extra: $selector::decode($extra)?, )?
                    } )?), )+
                    _ => None,
                }
            }
        }
    };
}

const FUNCTION_WORDS: usize = 6;
pub const INSTRUCTION_BYTES: usize = Instruction::BYTES;
pub const FUNCTION_BYTES: usize = 2 + 4 * FUNCTION_WORDS;
pub const MODULE_ENTRY_BYTES: usize = ModuleEntry::BYTES;
pub const CONSTANT_BYTES: usize = 9;

/// Private verifier encoding. Each view must span exactly one record.
pub trait Encoding: Sized {
    fn encode(self, slot: &mut [u8]) -> Option<()>;
    fn decode(slot: &[u8]) -> Option<Self>;
}

/// A packed instruction or module entry. The selector byte follows the tag,
/// then the little-endian words in declaration order. Unused storage is zero.
pub struct RecordLayout {
    pub name: &'static str,
    pub tag: u8,
    pub words: &'static [&'static str],
    pub selector: Option<SelectorLayout>,
}

pub struct SelectorLayout {
    pub name: &'static str,
    pub is_flag: bool,
    pub variants: &'static [(&'static str, u8)],
}

records! {
    /// The order of requests is observable. Each request is followed by its
    /// attributes, then the imports or indirect exports from that request.
    /// Local bindings and exports stand alone. No row contains host identity.
    ModuleEntry, 2,
    0 => Request { specifier: ConstantId },
    1 => Attribute { key: ConstantId, value: ConstantId },
    2 => Import { local: ConstantId, imported: ConstantId },
    3 => ImportNamespace { local: ConstantId },
    4 => ExportFrom { imported: ConstantId, exported: ConstantId },
    5 => ExportNamespace { exported: ConstantId },
    6 => ExportStar,
    7 => Export { local: ConstantId, exported: ConstantId },
    8 => Binding { name: ConstantId; kind: Declaration },
    9 => Function { name: ConstantId, function: FunctionId },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ModuleEntryId(pub u32);

records! {
    Instruction, 3,
    0 => LoadConstant { dst: Register, constant: ConstantId },
    1 => Unary { dst: Register, src: Register; op: UnaryOp },
    2 => Binary { dst: Register, left: Register, right: Register; op: BinaryOp },
    3 => Return { src: Register },
    4 => Move { dst: Register, src: Register },
    5 => Jump { target: Target },
    6 => Branch { test: Register, target: Target; when: Condition },
    7 => Throw { src: Register },
    8 => Declare { name: ConstantId; kind: Declaration },
    9 => Initialize { name: ConstantId, src: Register },
    10 => LoadName { dst: Register, name: ConstantId; strict: bool },
    11 => StoreName { name: ConstantId, src: Register; strict: bool },
    12 => TypeofName { dst: Register, name: ConstantId; strict: bool },
    13 => EnterScope,
    14 => LeaveScope,
    15 => CloneScope,
    16 => NewObject { dst: Register },
    17 => NewArray { dst: Register },
    18 => DefineProperty { object: Register, key: Register, value: Register },
    19 => GetProperty { dst: Register, object: Register, key: Register },
    20 => SetProperty { object: Register, key: Register, value: Register; strict: bool },
    // The call window holds the callee, receiver (Call only), then count arguments.
    21 => Call { dst: Register, callee: Register, count: u32 },
    22 => Construct { dst: Register, callee: Register, count: u32 },
    // Region ends immediately before target. Only guest throws enter a handler.
    23 => Handler { target: Target, dst: Register, scopes: u32 },
    24 => Closure { dst: Register, function: FunctionId },
    25 => Argument { dst: Register, index: u32 },
    26 => Rest { dst: Register, start: u32 },
    27 => This { dst: Register },
    28 => NewTarget { dst: Register },
    29 => ToPropertyKey { dst: Register, src: Register },
    30 => SetPrototype { object: Register, value: Register },
    31 => RegExp { dst: Register, pattern: ConstantId, flags: ConstantId },
    32 => IteratorKey { dst: Register },
    33 => RequireObject { src: Register; kind: ObjectCheck },
    34 => DeleteProperty { dst: Register, object: Register, key: Register; strict: bool },
    35 => DeleteName { dst: Register, name: ConstantId },
    36 => ToString { dst: Register, src: Register },
    37 => ForInStart { dst: Cursor, object: Register },
    38 => ForInNext { dst: Register, enumerator: Cursor },
    39 => DefineMethod { object: Register, key: Register, function: FunctionId; kind: MethodKind },
    40 => Arguments { dst: Register; mapped: bool },
    // Source followed by count excluded property keys. The result is a preallocated object.
    41 => CopyDataProperties { dst: Register, src: Register, count: u32 },
    // Caller tests intrinsic identity before treating this as direct eval.
    42 => CallEval { dst: Register, callee: Register, count: u32; strict: bool },
    // One cooked/raw pair per template string. The instruction identifies the site.
    43 => Template { dst: Register, first: ConstantId, count: u32 },
    44 => NamedClosure { dst: Register, function: FunctionId, key: Register },
    45 => GeneratorStart,
    46 => Yield { dst: Register, src: Register, returned: Target },
    47 => Await { dst: Register, src: Register },
    // The frame owns the variable scope. Bytecode cannot supply its identity.
    48 => StoreBlockFunction { name: ConstantId, src: Register },
    87 => EnterCatchScope,
    88 => StoreScriptFunction { name: ConstantId, src: Register },
    49 => EnterBody {; parameter_expressions: bool },
    50 => AsyncIteratorKey { dst: Register },
    51 => AsyncFromSync { dst: Register, iterator: Register, next: Register },
    52 => DisposeKey { dst: Register; asynchronous: bool },
    53 => RequireCallable { src: Register },
    54 => SuppressedError { dst: Register, error: Register, suppressed: Register },
    // Forward the original iterator result object during synchronous delegation.
    55 => YieldResult { dst: Register, src: Register, returned: Target },
    // A reference retains the original name and base while the RHS runs.
    56 => ResolveName { dst: Cursor, name: ConstantId },
    57 => GetResolved { dst: Register, reference: Cursor; strict: bool },
    58 => PutResolved { reference: Cursor, value: Register; strict: bool },
    59 => AddField { class: Register, key: Register, function: FunctionId },
    60 => RunField { index: u32 },
    61 => EnterWith { object: Register },
    62 => WithBase { dst: Register, reference: Cursor },
    // Stored privately while argument expressions run, including spread.
    63 => StartList { list: Cursor },
    64 => AppendList { list: Cursor, value: Register },
    65 => CallList { dst: Register, callee: Register, list: Cursor; kind: CallKind },
    66 => DisposeResult { dst: Register; rejected: bool },
    // Private identities are resolved in the captured environment. Only the
    // decoded spelling, including the leading #, is stored in bytecode.
    67 => GetPrivate { dst: Register, object: Register, name: ConstantId },
    68 => SetPrivate { object: Register, name: ConstantId, value: Register },
    69 => HasPrivate { dst: Register, object: Register, name: ConstantId },
    70 => AddPrivate { object: Register, name: ConstantId, value: Register },
    71 => ImportMeta { dst: Register },
    // Source imports have no options. Their unused operand repeats dst.
    85 => ImportCall { dst: Register, specifier: Register, options: Register; phase: ImportPhase },
    // An evaluated Annex B.3.9 call cannot form a writable reference.
    86 => InvalidAssignmentTarget,
    // The reference window holds the receiver, the key and then the base.
    // Capturing the base is distinct from converting a computed key.
    72 => SuperBase { dst: Register },
    73 => GetSuper { dst: Register, reference: Register },
    74 => SetSuper { reference: Register, value: Register; strict: bool },
    75 => DeleteSuper,
    // Derived instance fields run only after super() binds its receiver.
    76 => DerivedStart { fields: u32 },
    77 => SuperConstructor { dst: Register },
    78 => ConstructSuper { dst: Register, callee: Register, count: u32 },
    79 => ForwardSuper { dst: Register, callee: Register },
    80 => BindThis { src: Register },
    81 => PrepareHeritage { dst: Register, parent: Register },
    // Constructor, instance prototype and optional inferred name.
    82 => DerivedClosure { dst: Register, function: FunctionId, heritage: Register; named: bool },
    83 => DefinePrivateMethod { class: Register, name: ConstantId, function: FunctionId;
                                kind: PrivateMethodKind },
    84 => StaticInitializer { dst: Register, class: Register, function: FunctionId },
    89 => RequireCoercible { src: Register, property: ConstantId },
    90 => PatternNext { src: Register, start: u32, end: u32 },
}

impl Instruction {
    /// The old `RequireObject` zero padding becomes the generic object
    /// check. No other selector or new diagnostic opcode existed in v21.
    pub const fn upgrade_from_v21(self) -> Option<Self> {
        if let Self::RequireObject { kind, .. } = self
            && !matches!(kind, ObjectCheck::Object)
        {
            return None;
        }
        if matches!(
            self,
            Self::RequireCoercible { .. } | Self::PatternNext { .. }
        ) {
            return None;
        }
        Some(self)
    }
}

trait Selector: Sized {
    const IS_FLAG: bool = false;
    const NAMES: &'static [(&'static str, u8)];
    fn encode(self) -> u8;
    fn decode(tag: u8) -> Option<Self>;
}

impl Selector for bool {
    const IS_FLAG: Self = true;
    const NAMES: &'static [(&'static str, u8)] = &[("false", 0), ("true", 1)];

    fn encode(self) -> u8 {
        u8::from(self)
    }

    fn decode(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

operators!(Declaration {
    Var = 0, Let = 1, Const = 2, FunctionName = 3, BodyVarCopy = 4, BodyVarShared = 5,
    LegacyVar = 6, GlobalFunction = 7, PrivateName = 8,
});
operators!(UnaryOp {
    Plus = 0, Minus = 1, Not = 2, BitNot = 3, Void = 4, Typeof = 5,
    ToNumeric = 6, Increment = 7, Decrement = 8,
});
operators!(BinaryOp {
    Add = 0, Subtract = 1, Multiply = 2, Divide = 3, Remainder = 4,
    StrictEqual = 5, StrictNotEqual = 6, Equal = 7, NotEqual = 8,
    Less = 9, LessEqual = 10, Greater = 11, GreaterEqual = 12,
    BitAnd = 13, BitOr = 14, BitXor = 15, LeftShift = 16, RightShift = 17,
    UnsignedRightShift = 18, Exponentiate = 19, In = 20, InstanceOf = 21,
});

impl BinaryOp {
    /// Classify every decoded selector before dispatch to specialized operators.
    pub const fn kind(self) -> BinaryKind {
        match self {
            Self::Add => BinaryKind::Numeric(NumericOp::Add),
            Self::Subtract => BinaryKind::Numeric(NumericOp::Subtract),
            Self::Multiply => BinaryKind::Numeric(NumericOp::Multiply),
            Self::Divide => BinaryKind::Numeric(NumericOp::Divide),
            Self::Remainder => BinaryKind::Numeric(NumericOp::Remainder),
            Self::Exponentiate => BinaryKind::Numeric(NumericOp::Exponentiate),
            Self::BitAnd => BinaryKind::Numeric(NumericOp::BitAnd),
            Self::BitOr => BinaryKind::Numeric(NumericOp::BitOr),
            Self::BitXor => BinaryKind::Numeric(NumericOp::BitXor),
            Self::LeftShift => BinaryKind::Numeric(NumericOp::LeftShift),
            Self::RightShift => BinaryKind::Numeric(NumericOp::RightShift),
            Self::UnsignedRightShift => BinaryKind::Numeric(NumericOp::UnsignedRightShift),
            Self::Equal => BinaryKind::Compare(Comparison::Equal),
            Self::NotEqual => BinaryKind::Compare(Comparison::NotEqual),
            Self::Less => BinaryKind::Compare(Comparison::Less),
            Self::LessEqual => BinaryKind::Compare(Comparison::LessEqual),
            Self::Greater => BinaryKind::Compare(Comparison::Greater),
            Self::GreaterEqual => BinaryKind::Compare(Comparison::GreaterEqual),
            Self::StrictEqual => BinaryKind::StrictEqual,
            Self::StrictNotEqual => BinaryKind::StrictNotEqual,
            Self::In => BinaryKind::In,
            Self::InstanceOf => BinaryKind::InstanceOf,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BinaryKind {
    Numeric(NumericOp),
    Compare(Comparison),
    StrictEqual,
    StrictNotEqual,
    In,
    InstanceOf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NumericOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Exponentiate,
    BitAnd,
    BitOr,
    BitXor,
    LeftShift,
    RightShift,
    UnsignedRightShift,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
}

impl Comparison {
    pub const fn loose(self) -> bool {
        matches!(self, Self::Equal | Self::NotEqual)
    }
}

operators!(CallKind { Call = 0, Eval = 1, StrictEval = 2, Construct = 3, Super = 4 });
operators!(ImportPhase { Evaluation = 0, Source = 1, Deferred = 2 });
operators!(ObjectCheck { Object = 0, Iterator = 1, Close = 2, Pattern = 3 });
operators!(Condition { Truthy = 0, Falsy = 1, Nullish = 2, NotNullish = 3 });

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Register(pub u32);

/// Private state, numbered backwards from the end of this frame. The VM
/// checks the kind of an enumerator, argument list or binding reference.
/// No ordinary register operand or argument window can address its slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cursor(pub u32);

impl Cursor {
    /// Pass the verified register count of the current function or script.
    pub const fn register(self, registers: u32) -> Option<Register> {
        let Some(last) = registers.checked_sub(1) else {
            return None;
        };
        match last.checked_sub(self.0) {
            Some(slot) => Some(Register(slot)),
            None => None,
        }
    }
    /// The name and original base of a resolved reference occupy adjacent
    /// private slots, in descending order. Neither can hold a public value.
    pub const fn pair(self, registers: u32) -> Option<[Register; 2]> {
        let Some(name) = self.register(registers) else {
            return None;
        };
        let Some(base) = name.0.checked_sub(1) else {
            return None;
        };
        Some([name, Register(base)])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConstantId(pub u32);

/// An instruction ordinal, so a jump cannot enter an operand or data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Target(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FunctionId(pub u32);

/// Static metadata. Captured environments and function objects belong to the realm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Function {
    pub kind: FunctionKind,
    pub strict: bool,
    pub entry: Target,
    pub registers: u32,
    pub length: u32,
    pub name: Option<ConstantId>,
    pub source_start: u32,
    pub source_end: u32,
}

impl Function {
    /// A synthetic static block uses the method prologue with no source
    /// text. Written methods retain their nonempty source span. Both kinds
    /// of class initializer prohibit arguments in direct eval.
    pub fn is_class_initializer(self) -> bool {
        self.kind == FunctionKind::Initializer
            || self.kind == FunctionKind::Method && self.source_start == self.source_end
    }
}

impl Encoding for Function {
    fn encode(self, slot: &mut [u8]) -> Option<()> {
        let [kind, flags, payload @ ..]: &mut [u8; FUNCTION_BYTES] = slot.try_into().ok()?;
        *kind = self.kind.encode();
        *flags = u8::from(self.strict) | (u8::from(self.name.is_some()) << 1);
        let words: [u32; FUNCTION_WORDS] = [
            self.entry.0,
            self.registers,
            self.length,
            self.name.map_or(0, |id| id.0),
            self.source_start,
            self.source_end,
        ];
        for (out, word) in payload.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *out = word.to_le_bytes();
        }
        Some(())
    }

    fn decode(slot: &[u8]) -> Option<Self> {
        let (&[kind, flags], payload) = slot.split_first_chunk::<2>()?;
        let ([entry, registers, length, name, start, end], []) = payload.as_chunks::<4>() else {
            return None;
        };
        let name = match (flags, u32::from_le_bytes(*name)) {
            (0 | 1, 0) => None,
            (2 | 3, index) => Some(ConstantId(index)),
            _ => return None,
        };
        Some(Self {
            kind: FunctionKind::decode(kind)?,
            strict: flags & 1 != 0,
            entry: Target(u32::from_le_bytes(*entry)),
            registers: u32::from_le_bytes(*registers),
            length: u32::from_le_bytes(*length),
            name,
            source_start: u32::from_le_bytes(*start),
            source_end: u32::from_le_bytes(*end),
        })
    }
}

operators!(FunctionKind {
    Normal = 0, Method = 1, Arrow = 2, Async = 3, AsyncMethod = 4,
    AsyncArrow = 5, Generator = 6, GeneratorMethod = 7, AsyncGenerator = 8,
    AsyncGeneratorMethod = 9, Class = 10, Initializer = 11, DerivedClass = 12,
    DefaultBase = 13,
});

/// Function object shape derived from a decoded kind, independent of the
/// realm's intrinsic objects. Only the original kind is persisted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FunctionShape {
    Constructor,
    Plain,
    Async,
    Generator,
    AsyncGenerator,
}

impl FunctionKind {
    /// Name and tag pairs for the first byte of a packed function.
    pub const TAGS: &'static [(&'static str, u8)] = <Self as Selector>::NAMES;

    pub const fn shape(self) -> FunctionShape {
        match self {
            Self::Normal | Self::Class | Self::DefaultBase | Self::DerivedClass => {
                FunctionShape::Constructor
            }
            Self::Method | Self::Arrow | Self::Initializer => FunctionShape::Plain,
            Self::Async | Self::AsyncMethod | Self::AsyncArrow => FunctionShape::Async,
            Self::Generator | Self::GeneratorMethod => FunctionShape::Generator,
            Self::AsyncGenerator | Self::AsyncGeneratorMethod => FunctionShape::AsyncGenerator,
        }
    }

    pub const fn is_constructor(self) -> bool {
        matches!(self.shape(), FunctionShape::Constructor)
    }

    pub const fn is_base_class(self) -> bool {
        matches!(self, Self::Class | Self::DefaultBase)
    }

    pub const fn is_class(self) -> bool {
        self.is_base_class() || matches!(self, Self::DerivedClass)
    }

    pub const fn is_generator(self) -> bool {
        matches!(
            self.shape(),
            FunctionShape::Generator | FunctionShape::AsyncGenerator
        )
    }

    pub const fn is_async(self) -> bool {
        matches!(
            self.shape(),
            FunctionShape::Async | FunctionShape::AsyncGenerator
        )
    }

    pub const fn is_arrow(self) -> bool {
        matches!(self, Self::Arrow | Self::AsyncArrow)
    }

    pub const fn is_method(self) -> bool {
        matches!(
            self,
            Self::Method | Self::GeneratorMethod | Self::AsyncMethod | Self::AsyncGeneratorMethod
        )
    }
}

operators!(MethodKind {
    ObjectMethod = 0, ObjectGetter = 1, ObjectSetter = 2,
    ClassMethod = 3, ClassGetter = 4, ClassSetter = 5,
});

operators!(PrivateMethodKind {
    InstanceMethod = 0, InstanceGetter = 1, InstanceSetter = 2,
    StaticMethod = 3, StaticGetter = 4, StaticSetter = 5,
});

impl PrivateMethodKind {
    pub const fn is_static(self) -> bool {
        matches!(
            self,
            Self::StaticMethod | Self::StaticGetter | Self::StaticSetter
        )
    }

    /// Class methods and accessors share function metadata rules across
    /// both namespaces. A private element is never an ordinary property.
    pub const fn method_kind(self) -> MethodKind {
        match self {
            Self::InstanceMethod | Self::StaticMethod => MethodKind::ClassMethod,
            Self::InstanceGetter | Self::StaticGetter => MethodKind::ClassGetter,
            Self::InstanceSetter | Self::StaticSetter => MethodKind::ClassSetter,
        }
    }
}

/// Range in the pool of decoded UTF-16 code units.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Text {
    pub start: u32,
    pub len: u32,
}

/// `BigInt` magnitude in the literal pool. The offset counts 16-bit units.
/// The length counts 32-bit limbs. Zero has no limbs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limbs {
    pub start: u32,
    pub len: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Constant {
    Undefined,
    Null,
    Boolean(bool),
    Number(f64),
    String(Text),
    BigInt(Limbs),
}

impl Encoding for Constant {
    fn encode(self, slot: &mut [u8]) -> Option<()> {
        let [tag, value @ ..]: &mut [u8; CONSTANT_BYTES] = slot.try_into().ok()?;
        let (kind, bits) = match self {
            Self::Undefined => (0, 0),
            Self::Null => (1, 0),
            Self::Boolean(b) => (2, u64::from(b)),
            Self::Number(n) => (3, n.to_bits()),
            Self::BigInt(limbs) => (5, u64::from(limbs.start) | (u64::from(limbs.len) << 32)),
            Self::String(text) => (4, u64::from(text.start) | (u64::from(text.len) << 32)),
        };
        *tag = kind;
        *value = bits.to_le_bytes();
        Some(())
    }

    fn decode(slot: &[u8]) -> Option<Self> {
        let &[tag, rest @ ..]: &[u8; CONSTANT_BYTES] = slot.try_into().ok()?;
        let bits = u64::from_le_bytes(rest);
        match (tag, bits) {
            (0, 0) => Some(Self::Undefined),
            (1, 0) => Some(Self::Null),
            (2, 0 | 1) => Some(Self::Boolean(bits != 0)),
            (3, _) => Some(Self::Number(f64::from_bits(bits))),
            (5, _) => Some(Self::BigInt(Limbs {
                start: u32::from_le_bytes(*rest.first_chunk()?),
                len: u32::from_le_bytes(*rest.last_chunk()?),
            })),
            (4, _) => Some(Self::String(Text {
                start: u32::from_le_bytes(*rest.first_chunk()?),
                len: u32::from_le_bytes(*rest.last_chunk()?),
            })),
            _ => None,
        }
    }
}
