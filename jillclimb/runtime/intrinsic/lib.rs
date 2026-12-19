//! Identities and property definitions of per-realm ECMAScript intrinsics.
#![no_std]

// Keep installation and internal dispatch on the same identity table.
macro_rules! retained_reflect {
    ($($method:ident => $intrinsic:ident,)+) => {
        /// Reflect functions retained even if the public Reflect object changes.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum RetainedReflect {
            $($method,)+
        }

        impl RetainedReflect {
            pub const fn method(self) -> ReflectMethod {
                match self {
                    $(Self::$method => ReflectMethod::$method,)+
                }
            }

            pub const fn intrinsic(self) -> Intrinsic {
                match self {
                    $(Self::$method => Intrinsic::$intrinsic,)+
                }
            }
        }

        impl ReflectMethod {
            const fn original(self) -> Option<Intrinsic> {
                match self {
                    Self::Construct => None,
                    $(Self::$method => Some(Intrinsic::$intrinsic),)+
                }
            }
        }
    };
}

// List prototypes before their users so installation needs no recursive traversal.
macro_rules! intrinsics {
    ($($id:literal $name:ident $(=> $parent:ident)?;)+) => {
        /// An original object retained by the realm even if its global binding is replaced.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Intrinsic {
            $($name = $id,)+
        }

        impl Intrinsic {
            pub const ALL: &[Self] = &[$(Self::$name,)+];

            pub const fn index(self) -> usize {
                match self { $(Self::$name => $id,)+ }
            }

            pub const fn parent(self) -> Option<Self> {
                match self { $(Self::$name => intrinsics!(@parent $($parent)?),)+ }
            }
        }
    };
    (@parent) => { None };
    (@parent $name:ident) => { Some(Self::$name) };
}

macro_rules! symbols {
    ($($id:literal $name:ident $key:literal;)+) => {
        /// Symbols with identity and description fixed by the language.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum WellKnownSymbol {
            $($name = $id,)+
        }

        impl WellKnownSymbol {
            pub const ALL: &[Self] = &[$(Self::$name,)+];

            pub const fn index(self) -> usize {
                match self { $(Self::$name => $id,)+ }
            }

            pub const fn key(self) -> &'static str {
                match self { $(Self::$name => $key,)+ }
            }

            pub const fn description(self) -> &'static str {
                match self { $(Self::$name => concat!("Symbol.", $key),)+ }
            }

            const fn method_name(self) -> &'static str {
                match self { $(Self::$name => concat!("[Symbol.", $key, "]"),)+ }
            }

            const fn getter_name(self) -> &'static str {
                match self { $(Self::$name => concat!("get [Symbol.", $key, "]"),)+ }
            }

            const fn setter_name(self) -> &'static str {
                match self { $(Self::$name => concat!("set [Symbol.", $key, "]"),)+ }
            }
        }
    };
}

// Define a dispatch token and its ECMAScript property in the same place.
macro_rules! builtins {
    ($($family:ident($method:ident) {
        $($owner:ident { $($id:literal $variant:ident($length:literal, $($def:tt)+);)+ })+
    })+) => {
        /// Immutable function identity. Dispatch uses this slot, never a guest-visible name.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Builtin {
            $($family($method),)+
        }

        impl Builtin {
            pub const ALL: &[Self] = &[$($($(Self::$family($method::$variant),)+)+)+];

            /// Stable snapshot token. These IDs do not carry host capabilities.
            pub const fn id(self) -> u32 {
                match self {
                    $($($(Self::$family($method::$variant) => $id,)+)+)+
                }
            }

            pub const fn from_id(id: u32) -> Option<Self> {
                match id {
                    $($($($id => Some(Self::$family($method::$variant)),)+)+)+
                    _ => None,
                }
            }

            pub const fn is_constructor(self) -> bool {
                matches!(
                    self.definition().role,
                    Role::Constructor { .. } | Role::ConstructorWithoutPrototype { .. }
                )
            }

            /// Realm creation and snapshot restore agree on the unchanging
            /// identities of function objects held in the original-object table.
            pub const fn original(self) -> Option<Intrinsic> {
                if let Self::Reflect(method) = self {
                    return method.original();
                }
                match self.definition().role {
                    Role::Constructor { function, .. }
                    | Role::ConstructorWithoutPrototype { function } => Some(function),
                    Role::FunctionPrototype => Some(Intrinsic::FunctionPrototype),
                    Role::ThrowTypeError => Some(Intrinsic::ThrowTypeError),
                    Role::LegacyGetter => Some(self.definition().owner),
                    Role::Method if matches!(self, Self::Array(ArrayMethod::Values)) => {
                        Some(Intrinsic::ArrayValues)
                    }
                    Role::Method if matches!(self, Self::Function(FunctionMethod::Eval)) => {
                        Some(Intrinsic::Eval)
                    }
                    Role::Method if matches!(self, Self::BigInt(BigIntMethod::ToString)) => {
                        Some(Intrinsic::BigIntToString)
                    }
                    Role::Method if matches!(self, Self::Promise(PromiseMethod::Resolve)) => {
                        Some(Intrinsic::PromiseResolve)
                    }
                    Role::Method if matches!(self, Self::BigInt(BigIntMethod::AsIntN)) => {
                        Some(Intrinsic::BigIntAsIntN)
                    }
                    Role::Method if matches!(self, Self::Math(MathMethod::Max)) => {
                        Some(Intrinsic::MathMax)
                    }
                    Role::Method | Role::Getter | Role::Setter => None,
                }
            }

            pub const fn definition(self) -> Definition {
                match self {
                    $($($(Self::$family($method::$variant) => const {
                        let (role, key, name) = builtins!(@member $($def)+);
                        Definition { owner: Intrinsic::$owner, role, key, name, length: $length }
                    },)+)+)+
                }
            }
        }

        $(#[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $method {
            $($($variant,)+)+
        })+
    };
    (@member $name:literal) => { (Role::Method, Key::String($name), $name) };
    (@member [$symbol:ident]) => {
        (Role::Method, Key::Symbol(WellKnownSymbol::$symbol), WellKnownSymbol::$symbol.method_name())
    };
    (@member get $name:literal) => {
        (Role::Getter, Key::String($name), concat!("get ", $name))
    };
    (@member set $name:literal) => {
        (Role::Setter, Key::String($name), concat!("set ", $name))
    };
    (@member get [$symbol:ident]) => {
        (Role::Getter, Key::Symbol(WellKnownSymbol::$symbol), WellKnownSymbol::$symbol.getter_name())
    };
    (@member set [$symbol:ident]) => {
        (Role::Setter, Key::Symbol(WellKnownSymbol::$symbol), WellKnownSymbol::$symbol.setter_name())
    };
    (@member $name:literal, $constructor:ident, $prototype:ident) => {
        (Role::Constructor { function: Intrinsic::$constructor, prototype: Intrinsic::$prototype },
         Key::String($name), $name)
    };
    (@member $name:literal, $constructor:ident) => {
        (Role::ConstructorWithoutPrototype { function: Intrinsic::$constructor },
         Key::String($name), $name)
    };
    (@member prototype) => {
        (Role::FunctionPrototype, Key::String("prototype"), "")
    };
    (@member legacy $name:literal) => {
        (Role::LegacyGetter, Key::String($name), concat!("get ", $name))
    };
    (@member thrower) => {
        (Role::ThrowTypeError, Key::String("caller"), "")
    };
}

// Invert the same declarations used by snapshot validation. Allocating
// in intrinsic order preserves parent links, slot numbers and fuel.
const ORIGINALS: &[Option<Builtin>] = &{
    let mut originals = [None; Intrinsic::ALL.len()];
    let mut methods = Builtin::ALL;
    while let Some((&method, tail)) = methods.split_first() {
        if let Some(name) = method.original()
            && let Some((_, slots)) = originals.split_at_mut_checked(name.index())
            && let Some(slot) = slots.first_mut()
        {
            *slot = Some(method);
        }
        methods = tail;
    }
    originals
};

impl Intrinsic {
    /// The native method and its original slot are one installation decision.
    pub fn function(self) -> Option<OriginalFunction> {
        let builtin = (*ORIGINALS.get(self.index())?)?;
        Some(OriginalFunction {
            name: self,
            builtin,
        })
    }
}

/// A method retained at a specific root, not just any native function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OriginalFunction {
    name: Intrinsic,
    builtin: Builtin,
}

impl OriginalFunction {
    pub const fn name(self) -> Intrinsic {
        self.name
    }

    pub const fn builtin(self) -> Builtin {
        self.builtin
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Definition {
    pub owner: Intrinsic,
    pub role: Role,
    pub key: Key,
    pub name: &'static str,
    pub length: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Constructor {
        function: Intrinsic,
        prototype: Intrinsic,
    },
    ConstructorWithoutPrototype {
        function: Intrinsic,
    },
    Method,
    Getter,
    Setter,
    FunctionPrototype,
    ThrowTypeError,
    LegacyGetter,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    String(&'static str),
    Symbol(WellKnownSymbol),
}

/// Arrays and typed arrays share sort destinations, but not indexed access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortMethod {
    Sort,
    ToSorted,
}

/// Iterator protocol keys whose storage must be available even during
/// synchronous dispatch through an intercepted property read.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IteratorField {
    Next,
    Return,
    Throw,
    Done,
    Value,
}

impl IteratorField {
    pub const METHODS: [Self; 3] = [Self::Next, Self::Return, Self::Throw];
    pub const RESULTS: [Self; 2] = [Self::Done, Self::Value];

    pub const fn units(self) -> &'static [u16] {
        match self {
            Self::Next => &[110, 101, 120, 116],
            Self::Return => &[114, 101, 116, 117, 114, 110],
            Self::Throw => &[116, 104, 114, 111, 119],
            Self::Done => &[100, 111, 110, 101],
            Self::Value => &[118, 97, 108, 117, 101],
        }
    }
}

intrinsics! {
    0 ObjectPrototype;
    1 FunctionPrototype => ObjectPrototype;
    2 Global => ObjectPrototype;
    3 Object => FunctionPrototype;
    4 Function => FunctionPrototype;
    5 IteratorPrototype => ObjectPrototype;
    6 Iterator => FunctionPrototype;
    7 Array => FunctionPrototype;
    8 ArrayPrototype => ObjectPrototype;
    9 String => FunctionPrototype;
    10 StringPrototype => ObjectPrototype;
    11 Number => FunctionPrototype;
    12 NumberPrototype => ObjectPrototype;
    13 Boolean => FunctionPrototype;
    14 BooleanPrototype => ObjectPrototype;
    15 BigInt => FunctionPrototype;
    16 BigIntPrototype => ObjectPrototype;
    17 Symbol => FunctionPrototype;
    18 SymbolPrototype => ObjectPrototype;
    19 RegExp => FunctionPrototype;
    20 RegExpPrototype => ObjectPrototype;
    21 Date => FunctionPrototype;
    22 DatePrototype => ObjectPrototype;
    23 Error => FunctionPrototype;
    24 ErrorPrototype => ObjectPrototype;
    25 Promise => FunctionPrototype;
    26 PromisePrototype => ObjectPrototype;
    27 Segmenter => FunctionPrototype;
    28 SegmenterPrototype => ObjectPrototype;
    29 TypeError => Error;
    30 TypeErrorPrototype => ErrorPrototype;
    31 EvalError => Error;
    32 EvalErrorPrototype => ErrorPrototype;
    33 RangeError => Error;
    34 RangeErrorPrototype => ErrorPrototype;
    35 ReferenceError => Error;
    36 ReferenceErrorPrototype => ErrorPrototype;
    37 SyntaxError => Error;
    38 SyntaxErrorPrototype => ErrorPrototype;
    39 UriError => Error;
    40 UriErrorPrototype => ErrorPrototype;
    41 AggregateError => Error;
    42 AggregateErrorPrototype => ErrorPrototype;
    43 ArrayIteratorPrototype => IteratorPrototype;
    44 StringIteratorPrototype => IteratorPrototype;
    45 RegExpStringIteratorPrototype => IteratorPrototype;
    46 SegmentIteratorPrototype => IteratorPrototype;
    47 Math => ObjectPrototype;
    48 Json => ObjectPrototype;
    49 Intl => ObjectPrototype;
    50 SegmentsPrototype => ObjectPrototype;
    51 Reflect => ObjectPrototype;
    52 ArrayBuffer => FunctionPrototype;
    53 ArrayBufferPrototype => ObjectPrototype;
    54 SharedArrayBuffer => FunctionPrototype;
    55 SharedArrayBufferPrototype => ObjectPrototype;
    56 DataView => FunctionPrototype;
    57 DataViewPrototype => ObjectPrototype;
    58 TypedArray => FunctionPrototype;
    59 TypedArrayPrototype => ObjectPrototype;
    60 Int8Array => TypedArray;
    61 Int8ArrayPrototype => TypedArrayPrototype;
    62 Uint8Array => TypedArray;
    63 Uint8ArrayPrototype => TypedArrayPrototype;
    64 Uint8ClampedArray => TypedArray;
    65 Uint8ClampedArrayPrototype => TypedArrayPrototype;
    66 Int16Array => TypedArray;
    67 Int16ArrayPrototype => TypedArrayPrototype;
    68 Uint16Array => TypedArray;
    69 Uint16ArrayPrototype => TypedArrayPrototype;
    70 Int32Array => TypedArray;
    71 Int32ArrayPrototype => TypedArrayPrototype;
    72 Uint32Array => TypedArray;
    73 Uint32ArrayPrototype => TypedArrayPrototype;
    74 BigInt64Array => TypedArray;
    75 BigInt64ArrayPrototype => TypedArrayPrototype;
    76 BigUint64Array => TypedArray;
    77 BigUint64ArrayPrototype => TypedArrayPrototype;
    78 Float16Array => TypedArray;
    79 Float16ArrayPrototype => TypedArrayPrototype;
    80 Float32Array => TypedArray;
    81 Float32ArrayPrototype => TypedArrayPrototype;
    82 Float64Array => TypedArray;
    83 Float64ArrayPrototype => TypedArrayPrototype;
    84 Map => FunctionPrototype;
    85 MapPrototype => ObjectPrototype;
    86 MapIteratorPrototype => IteratorPrototype;
    87 Set => FunctionPrototype;
    88 SetPrototype => ObjectPrototype;
    89 SetIteratorPrototype => IteratorPrototype;
    90 WeakMap => FunctionPrototype;
    91 WeakMapPrototype => ObjectPrototype;
    92 WeakSet => FunctionPrototype;
    93 WeakSetPrototype => ObjectPrototype;
    94 NumberFormat => FunctionPrototype;
    95 NumberFormatPrototype => ObjectPrototype;
    96 DateTimeFormat => FunctionPrototype;
    97 DateTimeFormatPrototype => ObjectPrototype;
    98 ArrayValues => FunctionPrototype;
    99 ThrowTypeError => FunctionPrototype;
    100 GeneratorFunction => Function;
    101 GeneratorFunctionPrototype => FunctionPrototype;
    102 GeneratorPrototype => IteratorPrototype;
    103 Eval => FunctionPrototype;
    104 Locale => FunctionPrototype;
    105 LocalePrototype => ObjectPrototype;
    106 SuppressedError => Error;
    107 SuppressedErrorPrototype => ErrorPrototype;
    108 BigIntToString => FunctionPrototype;
    109 Temporal => ObjectPrototype;
    110 TemporalNow => ObjectPrototype;
    111 Instant => FunctionPrototype;
    112 InstantPrototype => ObjectPrototype;
    113 PlainDate => FunctionPrototype;
    114 PlainDatePrototype => ObjectPrototype;
    115 PlainTime => FunctionPrototype;
    116 PlainTimePrototype => ObjectPrototype;
    117 PlainDateTime => FunctionPrototype;
    118 PlainDateTimePrototype => ObjectPrototype;
    119 ZonedDateTime => FunctionPrototype;
    120 ZonedDateTimePrototype => ObjectPrototype;
    121 Duration => FunctionPrototype;
    122 DurationPrototype => ObjectPrototype;
    123 PlainYearMonth => FunctionPrototype;
    124 PlainYearMonthPrototype => ObjectPrototype;
    125 PlainMonthDay => FunctionPrototype;
    126 PlainMonthDayPrototype => ObjectPrototype;
    127 AsyncIteratorPrototype => ObjectPrototype;
    128 AsyncFromSyncIteratorPrototype => AsyncIteratorPrototype;
    129 PromiseResolve => FunctionPrototype;
    130 Proxy => FunctionPrototype;
    131 ReflectDefineProperty => FunctionPrototype;
    132 ReflectDeleteProperty => FunctionPrototype;
    133 ReflectGet => FunctionPrototype;
    134 ReflectGetOwnPropertyDescriptor => FunctionPrototype;
    135 ReflectGetPrototypeOf => FunctionPrototype;
    136 ReflectHas => FunctionPrototype;
    137 ReflectIsExtensible => FunctionPrototype;
    138 ReflectOwnKeys => FunctionPrototype;
    139 ReflectPreventExtensions => FunctionPrototype;
    140 ReflectSet => FunctionPrototype;
    141 ReflectSetPrototypeOf => FunctionPrototype;
    142 AsyncFunction => Function;
    143 AsyncFunctionPrototype => FunctionPrototype;
    144 AsyncGeneratorFunction => Function;
    145 AsyncGeneratorFunctionPrototype => FunctionPrototype;
    146 AsyncGeneratorPrototype => AsyncIteratorPrototype;
    147 Atomics => ObjectPrototype;
    148 DisposableStack => FunctionPrototype;
    149 DisposableStackPrototype => ObjectPrototype;
    150 AsyncDisposableStack => FunctionPrototype;
    151 AsyncDisposableStackPrototype => ObjectPrototype;
    152 Collator => FunctionPrototype;
    153 CollatorPrototype => ObjectPrototype;
    154 WrapForValidIteratorPrototype => IteratorPrototype;
    155 IteratorHelperPrototype => IteratorPrototype;
    156 WeakRef => FunctionPrototype;
    157 WeakRefPrototype => ObjectPrototype;
    158 FinalizationRegistry => FunctionPrototype;
    159 FinalizationRegistryPrototype => ObjectPrototype;
    160 PluralRules => FunctionPrototype;
    161 PluralRulesPrototype => ObjectPrototype;
    162 DisplayNames => FunctionPrototype;
    163 DisplayNamesPrototype => ObjectPrototype;
    164 DurationFormat => FunctionPrototype;
    165 DurationFormatPrototype => ObjectPrototype;
    166 AbstractModuleSource => FunctionPrototype;
    167 AbstractModuleSourcePrototype => ObjectPrototype;
    168 ListFormat => FunctionPrototype;
    169 ListFormatPrototype => ObjectPrototype;
    170 RelativeTimeFormat => FunctionPrototype;
    171 RelativeTimeFormatPrototype => ObjectPrototype;
    172 LegacyCaller => FunctionPrototype;
    173 LegacyArguments => FunctionPrototype;
    174 ReflectApply => FunctionPrototype;
    175 BigIntAsIntN => FunctionPrototype;
    176 MathMax => FunctionPrototype;
}

symbols! {
    0 AsyncIterator "asyncIterator";
    1 HasInstance "hasInstance";
    2 IsConcatSpreadable "isConcatSpreadable";
    3 Iterator "iterator";
    4 Match "match";
    5 MatchAll "matchAll";
    6 Replace "replace";
    7 Search "search";
    8 Species "species";
    9 Split "split";
    10 ToPrimitive "toPrimitive";
    11 ToStringTag "toStringTag";
    12 Unscopables "unscopables";
    13 Dispose "dispose";
    14 AsyncDispose "asyncDispose";
}

builtins! {
    Object(ObjectMethod) {
        Global {
            0 Constructor(1, "Object", Object, ObjectPrototype);
        }
        Object {
            1 Assign(2, "assign");
            2 Create(2, "create");
            3 DefineProperties(2, "defineProperties");
            4 DefineProperty(3, "defineProperty");
            5 Entries(1, "entries");
            6 Freeze(1, "freeze");
            7 FromEntries(1, "fromEntries");
            8 GetOwnPropertyDescriptor(2, "getOwnPropertyDescriptor");
            9 GetOwnPropertyDescriptors(1, "getOwnPropertyDescriptors");
            10 GetOwnPropertyNames(1, "getOwnPropertyNames");
            11 GetOwnPropertySymbols(1, "getOwnPropertySymbols");
            12 GetPrototypeOf(1, "getPrototypeOf");
            13 GroupBy(2, "groupBy");
            14 HasOwn(2, "hasOwn");
            15 Is(2, "is");
            16 IsExtensible(1, "isExtensible");
            17 IsFrozen(1, "isFrozen");
            18 IsSealed(1, "isSealed");
            19 Keys(1, "keys");
            20 PreventExtensions(1, "preventExtensions");
            21 Seal(1, "seal");
            22 SetPrototypeOf(2, "setPrototypeOf");
            23 Values(1, "values");
        }
        ObjectPrototype {
            24 HasOwnProperty(1, "hasOwnProperty");
            25 IsPrototypeOf(1, "isPrototypeOf");
            26 PropertyIsEnumerable(1, "propertyIsEnumerable");
            27 ToLocaleString(0, "toLocaleString");
            28 ToString(0, "toString");
            29 ValueOf(0, "valueOf");
            30 ProtoGet(0, get "__proto__");
            31 ProtoSet(1, set "__proto__");
            32 DefineGetter(2, "__defineGetter__");
            33 DefineSetter(2, "__defineSetter__");
            34 LookupGetter(1, "__lookupGetter__");
            35 LookupSetter(1, "__lookupSetter__");
        }
    }
    Function(FunctionMethod) {
        Global {
            100 Constructor(1, "Function", Function, FunctionPrototype);
            108 Eval(1, "eval");
        }
        Function {
            101 Prototype(0, prototype);
        }
        FunctionPrototype {
            102 Apply(2, "apply");
            103 Bind(1, "bind");
            104 Call(1, "call");
            105 ToString(0, "toString");
            106 HasInstance(1, [HasInstance]);
            107 ThrowTypeError(0, thrower);
        }
        LegacyCaller {
            109 Caller(0, legacy "caller");
        }
        LegacyArguments {
            110 Arguments(0, legacy "arguments");
        }
    }
    Iterator(IteratorMethod) {
        Global {
            200 Constructor(0, "Iterator", Iterator, IteratorPrototype);
        }
        Iterator {
            227 Concat(0, "concat");
            213 From(1, "from");
            228 Zip(1, "zip");
            229 ZipKeyed(1, "zipKeyed");
        }
        IteratorPrototype {
            201 Iterator(0, [Iterator]);
            202 GetConstructor(0, get "constructor");
            203 SetConstructor(1, set "constructor");
            204 GetToStringTag(0, get [ToStringTag]);
            205 SetToStringTag(1, set [ToStringTag]);
            206 Every(1, "every");
            207 Some(1, "some");
            208 Find(1, "find");
            209 ForEach(1, "forEach");
            210 Reduce(1, "reduce");
            211 ToArray(0, "toArray");
            212 Dispose(0, [Dispose]);
            216 Map(1, "map");
            217 Filter(1, "filter");
            218 Take(1, "take");
            219 Drop(1, "drop");
            220 FlatMap(1, "flatMap");
            223 Includes(1, "includes");
            224 Join(1, "join");
            225 Chunks(1, "chunks");
            226 Windows(1, "windows");
        }
        WrapForValidIteratorPrototype {
            214 WrapNext(0, "next");
            215 WrapReturn(0, "return");
        }
        IteratorHelperPrototype {
            221 HelperNext(0, "next");
            222 HelperReturn(0, "return");
        }
    }
    Array(ArrayMethod) {
        Global {
            300 Constructor(1, "Array", Array, ArrayPrototype);
        }
        Array {
            301 From(1, "from");
            302 FromAsync(1, "fromAsync");
            303 IsArray(1, "isArray");
            304 Of(0, "of");
            305 Species(0, get [Species]);
        }
        ArrayPrototype {
            306 At(1, "at");
            307 Concat(1, "concat");
            308 CopyWithin(2, "copyWithin");
            309 Entries(0, "entries");
            310 Every(1, "every");
            311 Fill(1, "fill");
            312 Filter(1, "filter");
            313 Find(1, "find");
            314 FindIndex(1, "findIndex");
            315 FindLast(1, "findLast");
            316 FindLastIndex(1, "findLastIndex");
            317 Flat(0, "flat");
            318 FlatMap(1, "flatMap");
            319 ForEach(1, "forEach");
            320 Includes(1, "includes");
            321 IndexOf(1, "indexOf");
            322 Join(1, "join");
            323 Keys(0, "keys");
            324 LastIndexOf(1, "lastIndexOf");
            325 Map(1, "map");
            326 Pop(0, "pop");
            327 Push(1, "push");
            328 Reduce(1, "reduce");
            329 ReduceRight(1, "reduceRight");
            330 Reverse(0, "reverse");
            331 Shift(0, "shift");
            332 Slice(2, "slice");
            333 Some(1, "some");
            334 Sort(1, "sort");
            335 Splice(2, "splice");
            336 ToLocaleString(0, "toLocaleString");
            337 ToReversed(0, "toReversed");
            338 ToSorted(1, "toSorted");
            339 ToSpliced(2, "toSpliced");
            340 ToString(0, "toString");
            341 Unshift(1, "unshift");
            342 Values(0, "values");
            343 With(2, "with");
        }
        ArrayIteratorPrototype {
            344 Next(0, "next");
        }
    }
    String(StringMethod) {
        Global {
            400 Constructor(1, "String", String, StringPrototype);
        }
        String {
            401 FromCharCode(1, "fromCharCode");
            402 FromCodePoint(1, "fromCodePoint");
            403 Raw(1, "raw");
        }
        StringPrototype {
            404 At(1, "at");
            405 CharAt(1, "charAt");
            406 CharCodeAt(1, "charCodeAt");
            407 CodePointAt(1, "codePointAt");
            408 Concat(1, "concat");
            409 EndsWith(1, "endsWith");
            410 Includes(1, "includes");
            411 IndexOf(1, "indexOf");
            412 IsWellFormed(0, "isWellFormed");
            413 LastIndexOf(1, "lastIndexOf");
            414 LocaleCompare(1, "localeCompare");
            415 Match(1, "match");
            416 MatchAll(1, "matchAll");
            417 Normalize(0, "normalize");
            418 PadEnd(1, "padEnd");
            419 PadStart(1, "padStart");
            420 Repeat(1, "repeat");
            421 Replace(2, "replace");
            422 ReplaceAll(2, "replaceAll");
            423 Search(1, "search");
            424 Slice(2, "slice");
            425 Split(2, "split");
            426 StartsWith(1, "startsWith");
            427 Substring(2, "substring");
            428 ToLocaleLowerCase(0, "toLocaleLowerCase");
            429 ToLocaleUpperCase(0, "toLocaleUpperCase");
            430 ToLowerCase(0, "toLowerCase");
            431 ToString(0, "toString");
            432 ToUpperCase(0, "toUpperCase");
            433 ToWellFormed(0, "toWellFormed");
            434 Trim(0, "trim");
            435 TrimEnd(0, "trimEnd");
            436 TrimStart(0, "trimStart");
            437 ValueOf(0, "valueOf");
            438 Iterator(0, [Iterator]);
            439 Substr(2, "substr");
            440 Anchor(1, "anchor");
            441 Big(0, "big");
            442 Blink(0, "blink");
            443 Bold(0, "bold");
            444 Fixed(0, "fixed");
            445 Fontcolor(1, "fontcolor");
            446 Fontsize(1, "fontsize");
            447 Italics(0, "italics");
            448 Link(1, "link");
            449 Small(0, "small");
            450 Strike(0, "strike");
            451 Sub(0, "sub");
            452 Sup(0, "sup");
        }
        StringIteratorPrototype {
            453 Next(0, "next");
        }
    }
    Number(NumberMethod) {
        Global {
            500 Constructor(1, "Number", Number, NumberPrototype);
            501 ParseFloat(1, "parseFloat");
            502 ParseInt(2, "parseInt");
            503 GlobalIsFinite(1, "isFinite");
            504 GlobalIsNaN(1, "isNaN");
        }
        Number {
            505 IsFinite(1, "isFinite");
            506 IsInteger(1, "isInteger");
            507 IsNaN(1, "isNaN");
            508 IsSafeInteger(1, "isSafeInteger");
        }
        NumberPrototype {
            509 ToExponential(1, "toExponential");
            510 ToFixed(1, "toFixed");
            511 ToLocaleString(0, "toLocaleString");
            512 ToPrecision(1, "toPrecision");
            513 ToString(1, "toString");
            514 ValueOf(0, "valueOf");
        }
    }
    Boolean(BooleanMethod) {
        Global {
            600 Constructor(1, "Boolean", Boolean, BooleanPrototype);
        }
        BooleanPrototype {
            601 ValueOf(0, "valueOf");
            602 ToString(0, "toString");
        }
    }
    BigInt(BigIntMethod) {
        Global {
            700 Constructor(1, "BigInt", BigInt, BigIntPrototype);
        }
        BigInt {
            701 AsIntN(2, "asIntN");
            702 AsUintN(2, "asUintN");
        }
        BigIntPrototype {
            703 ToLocaleString(0, "toLocaleString");
            704 ToString(0, "toString");
            705 ValueOf(0, "valueOf");
        }
    }
    Symbol(SymbolMethod) {
        Global {
            800 Constructor(0, "Symbol", Symbol, SymbolPrototype);
        }
        Symbol {
            801 For(1, "for");
            802 KeyFor(1, "keyFor");
        }
        SymbolPrototype {
            803 Description(0, get "description");
            804 ToString(0, "toString");
            805 ValueOf(0, "valueOf");
            806 ToPrimitive(1, [ToPrimitive]);
        }
    }
    RegExp(RegExpMethod) {
        Global {
            900 Constructor(2, "RegExp", RegExp, RegExpPrototype);
        }
        RegExp {
            901 Escape(1, "escape");
            902 Species(0, get [Species]);
        }
        RegExpPrototype {
            903 Source(0, get "source");
            904 Flags(0, get "flags");
            905 HasIndices(0, get "hasIndices");
            906 Global(0, get "global");
            907 IgnoreCase(0, get "ignoreCase");
            908 Multiline(0, get "multiline");
            909 DotAll(0, get "dotAll");
            910 Unicode(0, get "unicode");
            911 UnicodeSets(0, get "unicodeSets");
            912 Sticky(0, get "sticky");
            913 Exec(1, "exec");
            914 Test(1, "test");
            915 ToString(0, "toString");
            916 Compile(2, "compile");
            917 Match(1, [Match]);
            918 MatchAll(1, [MatchAll]);
            919 Replace(2, [Replace]);
            920 Search(1, [Search]);
            921 Split(2, [Split]);
        }
        RegExpStringIteratorPrototype {
            922 Next(0, "next");
        }
    }
    RegExpLegacy(RegExpLegacyMethod) {
        RegExp {
            923 Input(0, get "input");
            924 SetInput(1, set "input");
            925 InputAlias(0, get "$_");
            926 SetInputAlias(1, set "$_");
            927 LastMatch(0, get "lastMatch");
            928 LastMatchAlias(0, get "$&");
            929 LastParen(0, get "lastParen");
            930 LastParenAlias(0, get "$+");
            931 LeftContext(0, get "leftContext");
            932 LeftContextAlias(0, get "$`");
            933 RightContext(0, get "rightContext");
            934 RightContextAlias(0, get "$'");
            935 Capture1(0, get "$1");
            936 Capture2(0, get "$2");
            937 Capture3(0, get "$3");
            938 Capture4(0, get "$4");
            939 Capture5(0, get "$5");
            940 Capture6(0, get "$6");
            941 Capture7(0, get "$7");
            942 Capture8(0, get "$8");
            943 Capture9(0, get "$9");
        }
    }
    Date(DateMethod) {
        Global {
            1000 Constructor(7, "Date", Date, DatePrototype);
        }
        Date {
            1001 Now(0, "now");
            1002 Parse(1, "parse");
            1003 Utc(7, "UTC");
        }
        DatePrototype {
            1004 GetTime(0, "getTime");
            1005 ValueOf(0, "valueOf");
            1006 GetTimezoneOffset(0, "getTimezoneOffset");
            1007 GetYear(0, "getYear");
            1008 SetYear(1, "setYear");
            1009 SetTime(1, "setTime");
            1010 ToString(0, "toString");
            1011 ToIsoString(0, "toISOString");
            1012 ToUtcString(0, "toUTCString");
            1013 ToDateString(0, "toDateString");
            1014 ToTimeString(0, "toTimeString");
            1015 ToJson(1, "toJSON");
            1016 ToPrimitive(1, [ToPrimitive]);
            1017 ToLocaleDateString(0, "toLocaleDateString");
            1018 ToLocaleTimeString(0, "toLocaleTimeString");
            1019 ToLocaleString(0, "toLocaleString");
            1020 GetDate(0, "getDate");
            1021 SetDate(1, "setDate");
            1022 GetDay(0, "getDay");
            1023 GetFullYear(0, "getFullYear");
            1024 SetFullYear(3, "setFullYear");
            1025 GetHours(0, "getHours");
            1026 SetHours(4, "setHours");
            1027 GetMilliseconds(0, "getMilliseconds");
            1028 SetMilliseconds(1, "setMilliseconds");
            1029 GetMinutes(0, "getMinutes");
            1030 SetMinutes(3, "setMinutes");
            1031 GetMonth(0, "getMonth");
            1032 SetMonth(2, "setMonth");
            1033 GetSeconds(0, "getSeconds");
            1034 SetSeconds(2, "setSeconds");
            1035 GetUtcDate(0, "getUTCDate");
            1036 SetUtcDate(1, "setUTCDate");
            1037 GetUtcDay(0, "getUTCDay");
            1038 GetUtcFullYear(0, "getUTCFullYear");
            1039 SetUtcFullYear(3, "setUTCFullYear");
            1040 GetUtcHours(0, "getUTCHours");
            1041 SetUtcHours(4, "setUTCHours");
            1042 GetUtcMilliseconds(0, "getUTCMilliseconds");
            1043 SetUtcMilliseconds(1, "setUTCMilliseconds");
            1044 GetUtcMinutes(0, "getUTCMinutes");
            1045 SetUtcMinutes(3, "setUTCMinutes");
            1046 GetUtcMonth(0, "getUTCMonth");
            1047 SetUtcMonth(2, "setUTCMonth");
            1048 GetUtcSeconds(0, "getUTCSeconds");
            1049 SetUtcSeconds(2, "setUTCSeconds");
        }
    }
    Error(ErrorMethod) {
        Global {
            1100 Constructor(1, "Error", Error, ErrorPrototype);
            1101 TypeError(1, "TypeError", TypeError, TypeErrorPrototype);
            1102 EvalError(1, "EvalError", EvalError, EvalErrorPrototype);
            1103 RangeError(1, "RangeError", RangeError, RangeErrorPrototype);
            1104 ReferenceError(1, "ReferenceError", ReferenceError, ReferenceErrorPrototype);
            1105 SyntaxError(1, "SyntaxError", SyntaxError, SyntaxErrorPrototype);
            1106 UriError(1, "URIError", UriError, UriErrorPrototype);
            1107 AggregateError(2, "AggregateError", AggregateError, AggregateErrorPrototype);
            1110 SuppressedError(3, "SuppressedError", SuppressedError, SuppressedErrorPrototype);
        }
        Error {
            1108 IsError(1, "isError");
        }
        ErrorPrototype {
            1109 ToString(0, "toString");
            1111 GetStack(0, get "stack");
            1112 SetStack(1, set "stack");
        }
    }
    Promise(PromiseMethod) {
        Global {
            1200 Constructor(1, "Promise", Promise, PromisePrototype);
        }
        Promise {
            1201 All(1, "all");
            1202 AllSettled(1, "allSettled");
            1203 Any(1, "any");
            1204 Race(1, "race");
            1205 Resolve(1, "resolve");
            1206 Reject(1, "reject");
            1207 Try(1, "try");
            1208 WithResolvers(0, "withResolvers");
            1209 Species(0, get [Species]);
        }
        PromisePrototype {
            1210 Then(2, "then");
            1211 Catch(1, "catch");
            1212 Finally(1, "finally");
        }
    }
    Math(MathMethod) {
        Math {
            1300 Abs(1, "abs");
            1301 Acos(1, "acos");
            1302 Acosh(1, "acosh");
            1303 Asin(1, "asin");
            1304 Asinh(1, "asinh");
            1305 Atan(1, "atan");
            1306 Atanh(1, "atanh");
            1307 Atan2(2, "atan2");
            1308 Cbrt(1, "cbrt");
            1309 Ceil(1, "ceil");
            1310 Clz32(1, "clz32");
            1311 Cos(1, "cos");
            1312 Cosh(1, "cosh");
            1313 Exp(1, "exp");
            1314 Expm1(1, "expm1");
            1315 F16round(1, "f16round");
            1316 Floor(1, "floor");
            1317 Fround(1, "fround");
            1318 Hypot(2, "hypot");
            1319 Imul(2, "imul");
            1320 Log(1, "log");
            1321 Log10(1, "log10");
            1322 Log1p(1, "log1p");
            1323 Log2(1, "log2");
            1324 Max(2, "max");
            1325 Min(2, "min");
            1326 Pow(2, "pow");
            1327 Random(0, "random");
            1328 Round(1, "round");
            1329 Sign(1, "sign");
            1330 Sin(1, "sin");
            1331 Sinh(1, "sinh");
            1332 Sqrt(1, "sqrt");
            1333 SumPrecise(1, "sumPrecise");
            1334 Tan(1, "tan");
            1335 Tanh(1, "tanh");
            1336 Trunc(1, "trunc");
        }
    }
    Json(JsonMethod) {
        Json {
            1400 Parse(2, "parse");
            1401 Stringify(3, "stringify");
            1402 IsRawJson(1, "isRawJSON");
            1403 RawJson(1, "rawJSON");
        }
    }
    Intl(IntlMethod) {
        Intl {
            1500 Segmenter(0, "Segmenter", Segmenter, SegmenterPrototype);
            1507 GetCanonicalLocales(1, "getCanonicalLocales");
            1508 SupportedValuesOf(1, "supportedValuesOf");
        }
        Segmenter {
            1501 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        SegmenterPrototype {
            1502 ResolvedOptions(0, "resolvedOptions");
            1503 Segment(1, "segment");
        }
        SegmentsPrototype {
            1504 Containing(1, "containing");
            1505 Iterator(0, [Iterator]);
        }
        SegmentIteratorPrototype {
            1506 Next(0, "next");
        }
    }
    Uri(UriMethod) {
        Global {
            1600 DecodeUri(1, "decodeURI");
            1601 EncodeUri(1, "encodeURI");
            1602 DecodeUriComponent(1, "decodeURIComponent");
            1603 EncodeUriComponent(1, "encodeURIComponent");
            1604 Escape(1, "escape");
            1605 Unescape(1, "unescape");
        }
    }
    Proxy(ProxyMethod) {
        Global {
            3800 Constructor(2, "Proxy", Proxy);
        }
        Proxy {
            3801 Revocable(2, "revocable");
        }
    }
    Reflect(ReflectMethod) {
        Reflect {
            1700 Apply(3, "apply");
            1701 Construct(2, "construct");
            1702 DefineProperty(3, "defineProperty");
            1703 DeleteProperty(2, "deleteProperty");
            1704 Get(2, "get");
            1705 GetOwnPropertyDescriptor(2, "getOwnPropertyDescriptor");
            1706 GetPrototypeOf(1, "getPrototypeOf");
            1707 Has(2, "has");
            1708 IsExtensible(1, "isExtensible");
            1709 OwnKeys(1, "ownKeys");
            1710 PreventExtensions(1, "preventExtensions");
            1711 Set(3, "set");
            1712 SetPrototypeOf(2, "setPrototypeOf");
        }
    }
    ArrayBuffer(ArrayBufferMethod) {
        Global {
            1800 Constructor(1, "ArrayBuffer", ArrayBuffer, ArrayBufferPrototype);
        }
        ArrayBuffer {
            1801 IsView(1, "isView");
            1802 Species(0, get [Species]);
        }
        ArrayBufferPrototype {
            1803 ByteLength(0, get "byteLength");
            1804 Detached(0, get "detached");
            1805 MaxByteLength(0, get "maxByteLength");
            1806 Resizable(0, get "resizable");
            1807 Resize(1, "resize");
            1808 Slice(2, "slice");
            1809 Transfer(0, "transfer");
            1810 TransferToFixedLength(0, "transferToFixedLength");
            1811 Immutable(0, get "immutable");
            1812 SliceToImmutable(2, "sliceToImmutable");
            1813 TransferToImmutable(0, "transferToImmutable");
        }
    }
    SharedArrayBuffer(SharedArrayBufferMethod) {
        Global {
            1900 Constructor(1, "SharedArrayBuffer", SharedArrayBuffer, SharedArrayBufferPrototype);
        }
        SharedArrayBuffer {
            1901 Species(0, get [Species]);
        }
        SharedArrayBufferPrototype {
            1902 ByteLength(0, get "byteLength");
            1903 Grow(1, "grow");
            1904 Growable(0, get "growable");
            1905 MaxByteLength(0, get "maxByteLength");
            1906 Slice(2, "slice");
        }
    }
    DataView(DataViewMethod) {
        Global {
            2000 Constructor(1, "DataView", DataView, DataViewPrototype);
        }
        DataViewPrototype {
            2001 Buffer(0, get "buffer");
            2002 ByteLength(0, get "byteLength");
            2003 ByteOffset(0, get "byteOffset");
            2004 GetInt8(1, "getInt8");
            2005 GetUint8(1, "getUint8");
            2006 GetInt16(1, "getInt16");
            2007 GetUint16(1, "getUint16");
            2008 GetInt32(1, "getInt32");
            2009 GetUint32(1, "getUint32");
            2010 GetBigInt64(1, "getBigInt64");
            2011 GetBigUint64(1, "getBigUint64");
            2012 GetFloat16(1, "getFloat16");
            2013 GetFloat32(1, "getFloat32");
            2014 GetFloat64(1, "getFloat64");
            2015 SetInt8(2, "setInt8");
            2016 SetUint8(2, "setUint8");
            2017 SetInt16(2, "setInt16");
            2018 SetUint16(2, "setUint16");
            2019 SetInt32(2, "setInt32");
            2020 SetUint32(2, "setUint32");
            2021 SetBigInt64(2, "setBigInt64");
            2022 SetBigUint64(2, "setBigUint64");
            2023 SetFloat16(2, "setFloat16");
            2024 SetFloat32(2, "setFloat32");
            2025 SetFloat64(2, "setFloat64");
        }
    }
    TypedArray(TypedArrayMethod) {
        TypedArray {
            2100 Constructor(0, "TypedArray", TypedArray, TypedArrayPrototype);
            2101 From(1, "from");
            2102 Of(0, "of");
            2103 Species(0, get [Species]);
        }
        Global {
            2104 Int8Array(3, "Int8Array", Int8Array, Int8ArrayPrototype);
            2105 Uint8Array(3, "Uint8Array", Uint8Array, Uint8ArrayPrototype);
            2106 Uint8ClampedArray(3, "Uint8ClampedArray", Uint8ClampedArray, Uint8ClampedArrayPrototype);
            2107 Int16Array(3, "Int16Array", Int16Array, Int16ArrayPrototype);
            2108 Uint16Array(3, "Uint16Array", Uint16Array, Uint16ArrayPrototype);
            2109 Int32Array(3, "Int32Array", Int32Array, Int32ArrayPrototype);
            2110 Uint32Array(3, "Uint32Array", Uint32Array, Uint32ArrayPrototype);
            2111 BigInt64Array(3, "BigInt64Array", BigInt64Array, BigInt64ArrayPrototype);
            2112 BigUint64Array(3, "BigUint64Array", BigUint64Array, BigUint64ArrayPrototype);
            2113 Float16Array(3, "Float16Array", Float16Array, Float16ArrayPrototype);
            2114 Float32Array(3, "Float32Array", Float32Array, Float32ArrayPrototype);
            2115 Float64Array(3, "Float64Array", Float64Array, Float64ArrayPrototype);
        }
        TypedArrayPrototype {
            2116 At(1, "at");
            2117 Buffer(0, get "buffer");
            2118 ByteLength(0, get "byteLength");
            2119 ByteOffset(0, get "byteOffset");
            2120 CopyWithin(2, "copyWithin");
            2121 Entries(0, "entries");
            2122 Every(1, "every");
            2123 Fill(1, "fill");
            2124 Filter(1, "filter");
            2125 Find(1, "find");
            2126 FindIndex(1, "findIndex");
            2127 FindLast(1, "findLast");
            2128 FindLastIndex(1, "findLastIndex");
            2129 ForEach(1, "forEach");
            2130 Includes(1, "includes");
            2131 IndexOf(1, "indexOf");
            2132 Join(1, "join");
            2133 Keys(0, "keys");
            2134 LastIndexOf(1, "lastIndexOf");
            2135 Length(0, get "length");
            2136 Map(1, "map");
            2137 Reduce(1, "reduce");
            2138 ReduceRight(1, "reduceRight");
            2139 Reverse(0, "reverse");
            2140 Set(1, "set");
            2141 Slice(2, "slice");
            2142 Some(1, "some");
            2143 Sort(1, "sort");
            2144 Subarray(2, "subarray");
            2145 ToLocaleString(0, "toLocaleString");
            2146 ToReversed(0, "toReversed");
            2147 ToSorted(1, "toSorted");
            2148 Values(0, "values");
            2149 With(2, "with");
            2150 ToStringTag(0, get [ToStringTag]);
        }
        Uint8Array {
            2151 FromBase64(1, "fromBase64");
            2152 FromHex(1, "fromHex");
        }
        Uint8ArrayPrototype {
            2153 SetFromBase64(1, "setFromBase64");
            2154 SetFromHex(1, "setFromHex");
            2155 ToBase64(0, "toBase64");
            2156 ToHex(0, "toHex");
        }
    }
    Atomics(AtomicsMethod) {
        Atomics {
            4000 Add(3, "add");
            4001 And(3, "and");
            4002 CompareExchange(4, "compareExchange");
            4003 Exchange(3, "exchange");
            4004 IsLockFree(1, "isLockFree");
            4005 Load(2, "load");
            4006 Notify(3, "notify");
            4007 Or(3, "or");
            4008 Pause(0, "pause");
            4009 Store(3, "store");
            4010 Sub(3, "sub");
            4011 Wait(4, "wait");
            4012 WaitAsync(4, "waitAsync");
            4013 Xor(3, "xor");
        }
    }
    Disposable(DisposableMethod) {
        Global {
            4100 Constructor(0, "DisposableStack", DisposableStack, DisposableStackPrototype);
            4110 AsyncConstructor(0, "AsyncDisposableStack", AsyncDisposableStack, AsyncDisposableStackPrototype);
        }
        DisposableStackPrototype {
            4101 Adopt(2, "adopt");
            4102 Defer(1, "defer");
            4103 Dispose(0, "dispose");
            4104 Disposed(0, get "disposed");
            4105 Move(0, "move");
            4106 Use(1, "use");
        }
        AsyncDisposableStackPrototype {
            4111 AsyncAdopt(2, "adopt");
            4112 AsyncDefer(1, "defer");
            4113 DisposeAsync(0, "disposeAsync");
            4114 AsyncDisposed(0, get "disposed");
            4115 AsyncMove(0, "move");
            4116 AsyncUse(1, "use");
        }
    }
    Collection(CollectionMethod) {
        Global {
            2200 Map(0, "Map", Map, MapPrototype);
            2201 Set(0, "Set", Set, SetPrototype);
            2202 WeakMap(0, "WeakMap", WeakMap, WeakMapPrototype);
            2203 WeakSet(0, "WeakSet", WeakSet, WeakSetPrototype);
            2245 WeakRef(1, "WeakRef", WeakRef, WeakRefPrototype);
            2246 FinalizationRegistry(1, "FinalizationRegistry", FinalizationRegistry, FinalizationRegistryPrototype);
        }
        Map {
            2204 MapGroupBy(2, "groupBy");
            2205 MapSpecies(0, get [Species]);
        }
        MapPrototype {
            2206 MapClear(0, "clear");
            2207 MapDelete(1, "delete");
            2208 MapEntries(0, "entries");
            2209 MapForEach(1, "forEach");
            2210 MapGet(1, "get");
            2211 MapGetOrInsert(2, "getOrInsert");
            2212 MapGetOrInsertComputed(2, "getOrInsertComputed");
            2213 MapHas(1, "has");
            2214 MapKeys(0, "keys");
            2215 MapSet(2, "set");
            2216 MapSize(0, get "size");
            2217 MapValues(0, "values");
        }
        MapIteratorPrototype {
            2218 MapNext(0, "next");
        }
        Set {
            2219 SetSpecies(0, get [Species]);
        }
        SetPrototype {
            2220 SetAdd(1, "add");
            2221 SetClear(0, "clear");
            2222 SetDelete(1, "delete");
            2223 SetDifference(1, "difference");
            2224 SetEntries(0, "entries");
            2225 SetForEach(1, "forEach");
            2226 SetHas(1, "has");
            2227 SetIntersection(1, "intersection");
            2228 SetIsDisjointFrom(1, "isDisjointFrom");
            2229 SetIsSubsetOf(1, "isSubsetOf");
            2230 SetIsSupersetOf(1, "isSupersetOf");
            2231 SetSize(0, get "size");
            2232 SetSymmetricDifference(1, "symmetricDifference");
            2233 SetUnion(1, "union");
            2234 SetValues(0, "values");
        }
        SetIteratorPrototype {
            2235 SetNext(0, "next");
        }
        WeakMapPrototype {
            2236 WeakMapDelete(1, "delete");
            2237 WeakMapGet(1, "get");
            2238 WeakMapGetOrInsert(2, "getOrInsert");
            2239 WeakMapGetOrInsertComputed(2, "getOrInsertComputed");
            2240 WeakMapHas(1, "has");
            2241 WeakMapSet(2, "set");
        }
        WeakSetPrototype {
            2242 WeakSetAdd(1, "add");
            2243 WeakSetDelete(1, "delete");
            2244 WeakSetHas(1, "has");
        }
        WeakRefPrototype {
            2247 WeakRefDeref(0, "deref");
        }
        FinalizationRegistryPrototype {
            2248 RegistryRegister(2, "register");
            2249 RegistryUnregister(1, "unregister");
        }
    }
    NumberFormat(NumberFormatMethod) {
        Intl {
            2300 Constructor(0, "NumberFormat", NumberFormat, NumberFormatPrototype);
        }
        NumberFormat {
            2301 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        NumberFormatPrototype {
            2302 Format(0, get "format");
            2303 FormatToParts(1, "formatToParts");
            2304 FormatRange(2, "formatRange");
            2305 FormatRangeToParts(2, "formatRangeToParts");
            2306 ResolvedOptions(0, "resolvedOptions");
        }
    }
    DateTimeFormat(DateTimeFormatMethod) {
        Intl {
            2400 Constructor(0, "DateTimeFormat", DateTimeFormat, DateTimeFormatPrototype);
        }
        DateTimeFormat {
            2401 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        DateTimeFormatPrototype {
            2402 Format(0, get "format");
            2403 FormatToParts(1, "formatToParts");
            2404 FormatRange(2, "formatRange");
            2405 FormatRangeToParts(2, "formatRangeToParts");
            2406 ResolvedOptions(0, "resolvedOptions");
        }
    }
    Generator(GeneratorMethod) {
        GeneratorFunction {
            2500 Constructor(1, "GeneratorFunction", GeneratorFunction, GeneratorFunctionPrototype);
        }
        GeneratorPrototype {
            2501 Next(1, "next");
            2502 Return(1, "return");
            2503 Throw(1, "throw");
        }
    }
    ModuleSource(ModuleSourceMethod) {
        AbstractModuleSource {
            4600 Constructor(0, "AbstractModuleSource", AbstractModuleSource, AbstractModuleSourcePrototype);
        }
        AbstractModuleSourcePrototype {
            4601 ToStringTag(0, get [ToStringTag]);
        }
    }
    Collator(CollatorMethod) {
        Intl {
            4200 Constructor(0, "Collator", Collator, CollatorPrototype);
        }
        Collator {
            4201 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        CollatorPrototype {
            4202 ResolvedOptions(0, "resolvedOptions");
            4203 Compare(0, get "compare");
        }
    }
    PluralRules(PluralRulesMethod) {
        Intl {
            4300 Constructor(0, "PluralRules", PluralRules, PluralRulesPrototype);
        }
        PluralRules {
            4301 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        PluralRulesPrototype {
            4302 ResolvedOptions(0, "resolvedOptions");
            4303 Select(1, "select");
            4304 SelectRange(2, "selectRange");
        }
    }
    DisplayNames(DisplayNamesMethod) {
        Intl {
            4400 Constructor(2, "DisplayNames", DisplayNames, DisplayNamesPrototype);
        }
        DisplayNames {
            4401 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        DisplayNamesPrototype {
            4402 ResolvedOptions(0, "resolvedOptions");
            4403 Of(1, "of");
        }
    }
    DurationFormat(DurationFormatMethod) {
        Intl {
            4500 Constructor(0, "DurationFormat", DurationFormat, DurationFormatPrototype);
        }
        DurationFormat {
            4501 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        DurationFormatPrototype {
            4502 ResolvedOptions(0, "resolvedOptions");
            4503 Format(1, "format");
            4504 FormatToParts(1, "formatToParts");
        }
    }
    ListFormat(ListFormatMethod) {
        Intl {
            4700 Constructor(0, "ListFormat", ListFormat, ListFormatPrototype);
        }
        ListFormat {
            4701 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        ListFormatPrototype {
            4702 ResolvedOptions(0, "resolvedOptions");
            4703 Format(1, "format");
            4704 FormatToParts(1, "formatToParts");
        }
    }
    RelativeTimeFormat(RelativeTimeFormatMethod) {
        Intl {
            4800 Constructor(0, "RelativeTimeFormat", RelativeTimeFormat, RelativeTimeFormatPrototype);
        }
        RelativeTimeFormat {
            4801 SupportedLocalesOf(1, "supportedLocalesOf");
        }
        RelativeTimeFormatPrototype {
            4802 ResolvedOptions(0, "resolvedOptions");
            4803 Format(2, "format");
            4804 FormatToParts(2, "formatToParts");
        }
    }
    Locale(LocaleMethod) {
        Intl {
            2600 Constructor(1, "Locale", Locale, LocalePrototype);
        }
        LocalePrototype {
            2601 BaseName(0, get "baseName");
            2602 Calendar(0, get "calendar");
            2603 CaseFirst(0, get "caseFirst");
            2604 Collation(0, get "collation");
            2605 FirstDayOfWeek(0, get "firstDayOfWeek");
            2606 HourCycle(0, get "hourCycle");
            2607 Language(0, get "language");
            2608 Maximize(0, "maximize");
            2609 Minimize(0, "minimize");
            2610 NumberingSystem(0, get "numberingSystem");
            2611 Numeric(0, get "numeric");
            2612 Region(0, get "region");
            2613 Script(0, get "script");
            2614 ToString(0, "toString");
            2615 GetCalendars(0, "getCalendars");
            2616 GetCollations(0, "getCollations");
            2617 GetHourCycles(0, "getHourCycles");
            2618 GetNumberingSystems(0, "getNumberingSystems");
            2619 GetTimeZones(0, "getTimeZones");
            2620 GetTextInfo(0, "getTextInfo");
            2621 GetWeekInfo(0, "getWeekInfo");
            2622 Variants(0, get "variants");
        }
    }
    TemporalNow(TemporalNowMethod) {
        TemporalNow {
            2700 TimeZoneId(0, "timeZoneId");
            2701 Instant(0, "instant");
            2702 PlainDateTimeIso(0, "plainDateTimeISO");
            2703 ZonedDateTimeIso(0, "zonedDateTimeISO");
            2704 PlainDateIso(0, "plainDateISO");
            2705 PlainTimeIso(0, "plainTimeISO");
        }
    }
    Instant(InstantMethod) {
        Temporal {
            2800 Constructor(1, "Instant", Instant, InstantPrototype);
        }
        Instant {
            2801 From(1, "from");
            2802 FromEpochMilliseconds(1, "fromEpochMilliseconds");
            2803 FromEpochNanoseconds(1, "fromEpochNanoseconds");
            2804 Compare(2, "compare");
        }
        InstantPrototype {
            2805 EpochMilliseconds(0, get "epochMilliseconds");
            2806 EpochNanoseconds(0, get "epochNanoseconds");
            2807 Add(1, "add");
            2808 Subtract(1, "subtract");
            2809 Until(1, "until");
            2810 Since(1, "since");
            2811 Round(1, "round");
            2812 Equals(1, "equals");
            2813 ToString(0, "toString");
            2814 ToLocaleString(0, "toLocaleString");
            2815 ToJson(0, "toJSON");
            2816 ValueOf(0, "valueOf");
            2817 ToZonedDateTimeIso(1, "toZonedDateTimeISO");
        }
        DatePrototype {
            2899 ToTemporalInstant(0, "toTemporalInstant");
        }
    }
    PlainDate(PlainDateMethod) {
        Temporal {
            2900 Constructor(3, "PlainDate", PlainDate, PlainDatePrototype);
        }
        PlainDate {
            2901 From(1, "from");
            2902 Compare(2, "compare");
        }
        PlainDatePrototype {
            2903 CalendarId(0, get "calendarId");
            2904 Era(0, get "era");
            2905 EraYear(0, get "eraYear");
            2906 Year(0, get "year");
            2907 Month(0, get "month");
            2908 MonthCode(0, get "monthCode");
            2909 Day(0, get "day");
            2910 DayOfWeek(0, get "dayOfWeek");
            2911 DayOfYear(0, get "dayOfYear");
            2912 WeekOfYear(0, get "weekOfYear");
            2913 YearOfWeek(0, get "yearOfWeek");
            2914 DaysInWeek(0, get "daysInWeek");
            2915 DaysInMonth(0, get "daysInMonth");
            2916 DaysInYear(0, get "daysInYear");
            2917 MonthsInYear(0, get "monthsInYear");
            2918 InLeapYear(0, get "inLeapYear");
            2919 ToPlainYearMonth(0, "toPlainYearMonth");
            2920 ToPlainMonthDay(0, "toPlainMonthDay");
            2921 Add(1, "add");
            2922 Subtract(1, "subtract");
            2923 With(1, "with");
            2924 WithCalendar(1, "withCalendar");
            2925 Until(1, "until");
            2926 Since(1, "since");
            2927 Equals(1, "equals");
            2928 ToPlainDateTime(0, "toPlainDateTime");
            2929 ToZonedDateTime(1, "toZonedDateTime");
            2930 ToString(0, "toString");
            2931 ToLocaleString(0, "toLocaleString");
            2932 ToJson(0, "toJSON");
            2933 ValueOf(0, "valueOf");
        }
    }
    PlainTime(PlainTimeMethod) {
        Temporal {
            3000 Constructor(0, "PlainTime", PlainTime, PlainTimePrototype);
        }
        PlainTime {
            3001 From(1, "from");
            3002 Compare(2, "compare");
        }
        PlainTimePrototype {
            3003 Hour(0, get "hour");
            3004 Minute(0, get "minute");
            3005 Second(0, get "second");
            3006 Millisecond(0, get "millisecond");
            3007 Microsecond(0, get "microsecond");
            3008 Nanosecond(0, get "nanosecond");
            3009 Add(1, "add");
            3010 Subtract(1, "subtract");
            3011 With(1, "with");
            3012 Until(1, "until");
            3013 Since(1, "since");
            3014 Round(1, "round");
            3015 Equals(1, "equals");
            3016 ToString(0, "toString");
            3017 ToLocaleString(0, "toLocaleString");
            3018 ToJson(0, "toJSON");
            3019 ValueOf(0, "valueOf");
        }
    }
    PlainDateTime(PlainDateTimeMethod) {
        Temporal {
            3100 Constructor(3, "PlainDateTime", PlainDateTime, PlainDateTimePrototype);
        }
        PlainDateTime {
            3101 From(1, "from");
            3102 Compare(2, "compare");
        }
        PlainDateTimePrototype {
            3103 CalendarId(0, get "calendarId");
            3104 Era(0, get "era");
            3105 EraYear(0, get "eraYear");
            3106 Year(0, get "year");
            3107 Month(0, get "month");
            3108 MonthCode(0, get "monthCode");
            3109 Day(0, get "day");
            3110 Hour(0, get "hour");
            3111 Minute(0, get "minute");
            3112 Second(0, get "second");
            3113 Millisecond(0, get "millisecond");
            3114 Microsecond(0, get "microsecond");
            3115 Nanosecond(0, get "nanosecond");
            3116 DayOfWeek(0, get "dayOfWeek");
            3117 DayOfYear(0, get "dayOfYear");
            3118 WeekOfYear(0, get "weekOfYear");
            3119 YearOfWeek(0, get "yearOfWeek");
            3120 DaysInWeek(0, get "daysInWeek");
            3121 DaysInMonth(0, get "daysInMonth");
            3122 DaysInYear(0, get "daysInYear");
            3123 MonthsInYear(0, get "monthsInYear");
            3124 InLeapYear(0, get "inLeapYear");
            3125 With(1, "with");
            3126 WithPlainTime(0, "withPlainTime");
            3127 WithCalendar(1, "withCalendar");
            3128 Add(1, "add");
            3129 Subtract(1, "subtract");
            3130 Until(1, "until");
            3131 Since(1, "since");
            3132 Round(1, "round");
            3133 Equals(1, "equals");
            3134 ToString(0, "toString");
            3135 ToLocaleString(0, "toLocaleString");
            3136 ToJson(0, "toJSON");
            3137 ValueOf(0, "valueOf");
            3138 ToZonedDateTime(1, "toZonedDateTime");
            3139 ToPlainDate(0, "toPlainDate");
            3140 ToPlainTime(0, "toPlainTime");
        }
    }
    ZonedDateTime(ZonedDateTimeMethod) {
        Temporal {
            3200 Constructor(2, "ZonedDateTime", ZonedDateTime, ZonedDateTimePrototype);
        }
        ZonedDateTime {
            3201 From(1, "from");
            3202 Compare(2, "compare");
        }
        ZonedDateTimePrototype {
            3203 CalendarId(0, get "calendarId");
            3204 TimeZoneId(0, get "timeZoneId");
            3205 Era(0, get "era");
            3206 EraYear(0, get "eraYear");
            3207 Year(0, get "year");
            3208 Month(0, get "month");
            3209 MonthCode(0, get "monthCode");
            3210 Day(0, get "day");
            3211 Hour(0, get "hour");
            3212 Minute(0, get "minute");
            3213 Second(0, get "second");
            3214 Millisecond(0, get "millisecond");
            3215 Microsecond(0, get "microsecond");
            3216 Nanosecond(0, get "nanosecond");
            3217 EpochMilliseconds(0, get "epochMilliseconds");
            3218 EpochNanoseconds(0, get "epochNanoseconds");
            3219 DayOfWeek(0, get "dayOfWeek");
            3220 DayOfYear(0, get "dayOfYear");
            3221 WeekOfYear(0, get "weekOfYear");
            3222 YearOfWeek(0, get "yearOfWeek");
            3223 HoursInDay(0, get "hoursInDay");
            3224 DaysInWeek(0, get "daysInWeek");
            3225 DaysInMonth(0, get "daysInMonth");
            3226 DaysInYear(0, get "daysInYear");
            3227 MonthsInYear(0, get "monthsInYear");
            3228 InLeapYear(0, get "inLeapYear");
            3229 OffsetNanoseconds(0, get "offsetNanoseconds");
            3230 Offset(0, get "offset");
            3231 With(1, "with");
            3232 WithPlainTime(0, "withPlainTime");
            3233 WithTimeZone(1, "withTimeZone");
            3234 WithCalendar(1, "withCalendar");
            3235 Add(1, "add");
            3236 Subtract(1, "subtract");
            3237 Until(1, "until");
            3238 Since(1, "since");
            3239 Round(1, "round");
            3240 Equals(1, "equals");
            3241 ToString(0, "toString");
            3242 ToLocaleString(0, "toLocaleString");
            3243 ToJson(0, "toJSON");
            3244 ValueOf(0, "valueOf");
            3245 StartOfDay(0, "startOfDay");
            3246 GetTimeZoneTransition(1, "getTimeZoneTransition");
            3247 ToInstant(0, "toInstant");
            3248 ToPlainDate(0, "toPlainDate");
            3249 ToPlainTime(0, "toPlainTime");
            3250 ToPlainDateTime(0, "toPlainDateTime");
        }
    }
    Duration(DurationMethod) {
        Temporal {
            3300 Constructor(0, "Duration", Duration, DurationPrototype);
        }
        Duration {
            3301 From(1, "from");
            3302 Compare(2, "compare");
        }
        DurationPrototype {
            3303 Years(0, get "years");
            3304 Months(0, get "months");
            3305 Weeks(0, get "weeks");
            3306 Days(0, get "days");
            3307 Hours(0, get "hours");
            3308 Minutes(0, get "minutes");
            3309 Seconds(0, get "seconds");
            3310 Milliseconds(0, get "milliseconds");
            3311 Microseconds(0, get "microseconds");
            3312 Nanoseconds(0, get "nanoseconds");
            3313 Sign(0, get "sign");
            3314 Blank(0, get "blank");
            3315 With(1, "with");
            3316 Negated(0, "negated");
            3317 Abs(0, "abs");
            3318 Add(1, "add");
            3319 Subtract(1, "subtract");
            3320 Round(1, "round");
            3321 Total(1, "total");
            3322 ToString(0, "toString");
            3323 ToJson(0, "toJSON");
            3324 ToLocaleString(0, "toLocaleString");
            3325 ValueOf(0, "valueOf");
        }
    }
    PlainYearMonth(PlainYearMonthMethod) {
        Temporal {
            3400 Constructor(2, "PlainYearMonth", PlainYearMonth, PlainYearMonthPrototype);
        }
        PlainYearMonth {
            3401 From(1, "from");
            3402 Compare(2, "compare");
        }
        PlainYearMonthPrototype {
            3403 CalendarId(0, get "calendarId");
            3404 Era(0, get "era");
            3405 EraYear(0, get "eraYear");
            3406 Year(0, get "year");
            3407 Month(0, get "month");
            3408 MonthCode(0, get "monthCode");
            3409 DaysInYear(0, get "daysInYear");
            3410 DaysInMonth(0, get "daysInMonth");
            3411 MonthsInYear(0, get "monthsInYear");
            3412 InLeapYear(0, get "inLeapYear");
            3413 With(1, "with");
            3414 Add(1, "add");
            3415 Subtract(1, "subtract");
            3416 Until(1, "until");
            3417 Since(1, "since");
            3418 Equals(1, "equals");
            3419 ToString(0, "toString");
            3420 ToLocaleString(0, "toLocaleString");
            3421 ToJson(0, "toJSON");
            3422 ValueOf(0, "valueOf");
            3423 ToPlainDate(1, "toPlainDate");
        }
    }
    PlainMonthDay(PlainMonthDayMethod) {
        Temporal {
            3500 Constructor(2, "PlainMonthDay", PlainMonthDay, PlainMonthDayPrototype);
        }
        PlainMonthDay {
            3501 From(1, "from");
        }
        PlainMonthDayPrototype {
            3502 CalendarId(0, get "calendarId");
            3503 MonthCode(0, get "monthCode");
            3504 Day(0, get "day");
            3505 With(1, "with");
            3506 Equals(1, "equals");
            3507 ToString(0, "toString");
            3508 ToLocaleString(0, "toLocaleString");
            3509 ToJson(0, "toJSON");
            3510 ValueOf(0, "valueOf");
            3511 ToPlainDate(1, "toPlainDate");
        }
    }
    AsyncIterator(AsyncIteratorMethod) {
        AsyncIteratorPrototype {
            3700 AsyncDispose(0, [AsyncDispose]);
            3701 AsyncIterator(0, [AsyncIterator]);
        }
        AsyncFromSyncIteratorPrototype {
            3702 Next(0, "next");
            3703 Return(0, "return");
            3704 Throw(0, "throw");
        }
    }
    AsyncFunction(AsyncFunctionMethod) {
        AsyncFunction {
            3900 Constructor(1, "AsyncFunction", AsyncFunction, AsyncFunctionPrototype);
        }
        AsyncGeneratorFunction {
            3901 GeneratorConstructor(1, "AsyncGeneratorFunction", AsyncGeneratorFunction, AsyncGeneratorFunctionPrototype);
        }
        AsyncGeneratorPrototype {
            3902 Next(1, "next");
            3903 Return(1, "return");
            3904 Throw(1, "throw");
        }
    }
}

retained_reflect! {
    Apply => ReflectApply,
    DefineProperty => ReflectDefineProperty,
    DeleteProperty => ReflectDeleteProperty,
    Get => ReflectGet,
    GetOwnPropertyDescriptor => ReflectGetOwnPropertyDescriptor,
    GetPrototypeOf => ReflectGetPrototypeOf,
    Has => ReflectHas,
    IsExtensible => ReflectIsExtensible,
    OwnKeys => ReflectOwnKeys,
    PreventExtensions => ReflectPreventExtensions,
    Set => ReflectSet,
    SetPrototypeOf => ReflectSetPrototypeOf,
}
