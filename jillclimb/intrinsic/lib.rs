//! Identities and property definitions of per-realm ECMAScript intrinsics.
#![no_std]
#![forbid(unsafe_code)]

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
                matches!(self.definition().role, Role::Constructor { .. })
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
    (@member $name:literal, $constructor:ident, $prototype:ident) => {
        (Role::Constructor { function: Intrinsic::$constructor, prototype: Intrinsic::$prototype },
         Key::String($name), $name)
    };
    (@member prototype) => {
        (Role::FunctionPrototype, Key::String("prototype"), "")
    };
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
    Method,
    Getter,
    Setter,
    FunctionPrototype,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    String(&'static str),
    Symbol(WellKnownSymbol),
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
        }
    }
    Iterator(IteratorMethod) {
        Global {
            200 Constructor(0, "Iterator", Iterator, IteratorPrototype);
        }
        IteratorPrototype {
            201 Iterator(0, [Iterator]);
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
            704 ToString(1, "toString");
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
        }
        Error {
            1108 IsError(1, "isError");
        }
        ErrorPrototype {
            1109 ToString(0, "toString");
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
}
