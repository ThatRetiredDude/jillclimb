// Run once in a fresh realm, before the embedder runs any guest script.
// The native service only exchanges store-local indices and typed operands.
(() => {
  "use strict";
  const bridge = globalThis.__willclimb;
  delete globalThis.__willclimb;

  // Do not consult guest prototypes for internal lists, records or slot access.
  const {
    ArrayBuffer,
    SharedArrayBuffer,
    BigInt,
    Number,
    Error,
    TypeError,
    RangeError,
    Uint8Array,
    Proxy,
  } = globalThis;
  const BIND = 99, SUCCESS = 0;
  if (bridge(BIND, bridge) !== SUCCESS)
    throw new TypeError("WebAssembly service already bound");
  const { create, defineProperty, getPrototypeOf, setPrototypeOf, freeze, is } =
    Object;
  const { apply, construct } = Reflect;
  const { asIntN } = BigInt;
  const iterator = Symbol.iterator;
  const local = { __proto__: null, TypeError, apply, asIntN, Array };
  const { Int32Array } = globalThis;
  const notify = Atomics.notify;
  const { fround, trunc } = Math;
  const { fromCodePoint } = String;
  const arrayPrototype = Array.prototype, join = arrayPrototype.join;
  const toPrimitive = Symbol.toPrimitive;
  const objectPrototype = Object.prototype, tagSymbol = Symbol.toStringTag;
  const fallbacks = new WeakMap();
  const getFallback = WeakMap.prototype.get.bind(fallbacks);
  const setFallback = WeakMap.prototype.set.bind(fallbacks);
  const slots = new WeakMap();
  const getSlot = WeakMap.prototype.get.bind(slots);
  const setSlot = WeakMap.prototype.set.bind(slots);
  const Map = globalThis.Map,
    mapGet = Map.prototype.get,
    mapSet = Map.prototype.set;
  const externIds = new Map();
  const getExtern = Map.prototype.get.bind(externIds);
  const setExtern = Map.prototype.set.bind(externIds);
  const minusZero = {};
  const callbacks = list(null);
  const externValues = list();
  const cached = create(null);
  const memories = list();

  // Operation and operand encodings shared with the private native service.
  const VALIDATE = 0, PARSE = 1, IMPORT_COUNT = 2, EXPORT_COUNT = 3;
  const IMPORT_KIND = 4, EXPORT_KIND = 5, NAME = 6;
  const CUSTOM_COUNT = 7, CUSTOM_LENGTH = 8, CUSTOM_COPY = 9;
  const IMPORT_TYPE = 10, IMPORT_SIGNATURE = 11, INSTANTIATE = 12;
  const LAST_INSTANCE = 13, EXPORT_ADDRESS = 14, FUNCTION_INDEX = 15;
  const SIGNATURE = 16, CALL = 17, RESUME = 18, THROW = 19, SLOT = 20;
  const GLOBAL_TYPE = 21, GLOBAL_GET = 22, GLOBAL_SET = 23;
  const TABLE_TYPE = 24,
    TABLE_LENGTH = 25,
    TABLE_GROW = 26,
    TABLE_GET = 27,
    TABLE_SET = 28;
  const MEMORY_FLAGS = 29, MEMORY_PAGES = 30, MEMORY_GROW = 31;
  const MEMORY_IN = 32, MEMORY_OUT = 33, DETACH = 34;
  const LAST_EXN = 35, EXN_TAG = 36, EXN_READ = 37, EXN_NEW = 38;
  const GLOBAL_NEW = 39, MEMORY_GENERATION = 40, ALIAS_SHARED = 42;

  const CHECK_OPERAND = 100,
    BEGIN_IMPORT_CHECKS = 101,
    CALLBACK_INTRINSIC = 130;
  const REALM_OBJECT = 120, REALM_ERROR = 121, BUFFER_SOURCE = 122;
  const DEPTH = 140, ABANDON = 141;

  // On entry to Wasm a positive reply is a callback index; a negative
  // one reports a failure or a request to notify local waiters.
  const INVALID_MODULE = -1, LINK_ERROR = -2, TRAP = -3, INVALID_ARGUMENT = -4;
  const OUT_OF_BOUNDS = -5, THROWN = -6, NOTIFY = -7, INVALID_BUILTIN = -8;
  const BUILTIN_TRAP = -1;
  const SLOT_TAG = 0, SLOT_LOW = 1, SLOT_HIGH = 2;
  const NOTIFY_MEMORY = 0, NOTIFY_OFFSET = 1, NOTIFY_LIMIT = 2;
  const IMPORT_MODULE = 0, IMPORT_NAME = 1, EXPORT_NAME = 2, CUSTOM_NAME = 3;
  const PARAMETERS = 0, RESULTS = 1;

  const CALLBACK_TYPE_ERROR = 0, CALLBACK_APPLY = 1, CALLBACK_AS_INT_N = 2;
  const CALLBACK_TO_NUMBER = 3, CALLBACK_GET = 4, CALLBACK_OBJECT = 5;
  const CALLBACK_FUNCTION_PROTOTYPE = 6, CALLBACK_PROXY = 7;
  const CALLBACK_ARRAY = 8, CALLBACK_ERROR = 9;

  const FUNC = 0, TABLE = 1, MEMORY = 2, GLOBAL = 3, TAG = 4;
  const MODULE = 5, INSTANCE = 6, EXCEPTION = 7;
  const I32 = 127, I64 = 126, F32 = 125, F64 = 124, V128 = 123;
  const NULL = 113, FUNCREF = 112, EXTERN = 111, ANY = 110, EQ = 109;
  const I31 = 108, STRUCT = 107, ARRAY = 106, EXN = 105, NOEXN = 116;
  const NON_NULL = 128, MUTABLE = 256, WIDE = 256, CONCRETE = 512;
  const TYPE_MASK = 127, WRAP_EXTERN = 1, I31_PAYLOAD = 0x7fffffff;
  const WORD_BITS = 32n, WORD_MASK = 0xffffffffn, I64_BITS = 64;
  const U32_MAX = 0xffffffff, U64_MAX = 0xffffffffffffffffn;
  const HAS_MAXIMUM = 1,
    SHARED_MEMORY = 2,
    WIDE_ADDRESS = 4,
    PAGE_BYTES = 65536;
  const kinds = ["function", "table", "memory", "global", "tag"];
  const types = {
    __proto__: null,
    i32: I32,
    i64: I64,
    f32: F32,
    f64: F64,
    v128: V128,
    anyfunc: FUNCREF,
    externref: EXTERN,
  };

  function list(...values) {
    return setPrototypeOf(values, null);
  }
  function record(object, kind, id) {
    const value = { __proto__: null, kind, id };
    setSlot(object, value);
    return value;
  }
  function slot(object, kind) {
    const value = getSlot(object);
    if (!value || value.kind !== kind)
      throw new TypeError("incompatible WebAssembly object");
    return value;
  }
  function object(value, Type = TypeError) {
    if (primitive(value)) throw new Type("expected an object");
    return value;
  }
  function property(target, name, value, writable) {
    defineProperty(target, name, {
      __proto__: null,
      value,
      writable,
      configurable: true,
    });
  }
  // Web IDL, internally creating a new object implementing an interface:
  // read newTarget.prototype once, after argument conversion and in the
  // constructor's realm. Derived classes avoid an earlier implicit read.
  function prototype(target, ctor, name, error = false) {
    const proto = target.prototype;
    if (!primitive(proto)) return proto;
    const base = bridge(error ? REALM_ERROR : REALM_OBJECT, target);
    if (base === (error ? Error.prototype : objectPrototype))
      return ctor.prototype;
    return fallback(base, name, error);
  }
  function fallback(base, name, error) {
    // Only the initial global has the Wasm grant. For other realms keep a
    // stable interface prototype without installing constructors or handing
    // out methods (and thus functions) from the privileged realm.
    let table = getFallback(base);
    if (table === undefined) {
      table = create(null);
      setFallback(base, table);
    }
    let result = table[name];
    if (result === undefined) {
      result = create(base);
      if (error) {
        property(result, "name", name, true);
        property(result, "message", "", true);
      } else property(result, tagSymbol, "WebAssembly." + name, false);
      table[name] = result;
    }
    return result;
  }

  function nativeError(name) {
    class WasmError extends Error {
      constructor(message, options = undefined) {
        const proto = prototype(new.target, WasmError, name, true);
        return setPrototypeOf(new Error(message, options), proto);
      }
    }
    // Unlike an IDL interface, a native error also accepts calls without new.
    const callable = new Proxy(WasmError, {
      __proto__: null,
      apply(target, receiver, args) {
        return construct(target, args);
      },
    });
    property(WasmError, "name", name, false);
    property(WasmError.prototype, "constructor", callable, true);
    property(WasmError.prototype, "name", name, true);
    property(WasmError.prototype, "message", "", true);
    return callable;
  }
  const CompileError = nativeError("CompileError");
  const LinkError = nativeError("LinkError");
  const RuntimeError = nativeError("RuntimeError");

  function check(status, Type = TypeError) {
    if (status >= 0) return status;
    if (status === INVALID_MODULE)
      throw new CompileError("invalid WebAssembly module");
    if (status === LINK_ERROR)
      throw new LinkError("incompatible WebAssembly import");
    if (status === INVALID_ARGUMENT)
      throw new Type("invalid WebAssembly argument");
    if (status === OUT_OF_BOUNDS)
      throw new RangeError("WebAssembly bounds exceeded");
    if (status === THROWN) throw exception(bridge(LAST_EXN));
    if (status === INVALID_BUILTIN)
      throw new CompileError("incompatible WebAssembly built-in");
    throw new RuntimeError("WebAssembly trap");
  }

  const UTF8_CONTINUATION = 0x80, UTF8_THREE = 0xe0, UTF8_FOUR = 0xf0;
  const UTF8_PAYLOAD = 0x3f, UTF8_BITS = 6, CHUNK_POINTS = 256;
  // The module validator has already checked that names are well-formed UTF-8.
  function name(id, which, i) {
    const size = bridge(NAME, id, which, i);
    const buffer = new ArrayBuffer(size);
    check(bridge(NAME, id, which, i, buffer));
    const bytes = new Uint8Array(buffer);
    const chunks = list(), points = list();
    let j = 0, next = 0;
    while (j < size) {
      let code = bytes[j++];
      if (code >= UTF8_CONTINUATION) {
        let count = code < UTF8_THREE ? 1 : code < UTF8_FOUR ? 2 : 3;
        code &= UTF8_PAYLOAD >> count;
        while (count-- > 0)
          code = (code << UTF8_BITS) | (bytes[j++] & UTF8_PAYLOAD);
      }
      points[next++] = code;
      if (next === CHUNK_POINTS || j === size) {
        points.length = next;
        chunks[chunks.length] = apply(fromCodePoint, undefined, points);
        next = 0;
      }
    }
    return apply(join, chunks, [""]);
  }
  function entries(module, imports) {
    const m = slot(module, MODULE);
    const result = list();
    const length = bridge(imports ? IMPORT_COUNT : EXPORT_COUNT, m.id);
    for (let i = 0; i < length; i++) {
      const kind = kinds[bridge(imports ? IMPORT_KIND : EXPORT_KIND, m.id, i)];
      if (imports && m.hidden[i] !== undefined) continue;
      result[result.length] = imports
        ? {
          module: name(m.id, IMPORT_MODULE, i),
          name: name(m.id, IMPORT_NAME, i),
          kind,
        }
        : { name: name(m.id, EXPORT_NAME, i), kind };
    }
    return setPrototypeOf(result, arrayPrototype);
  }

  // Compile options are part of the immutable module. Only recognized
  // imports are hidden from Module.imports and bypass guest lookup.
  const { fromCharCode } = String;
  const { charCodeAt, codePointAt, substring, toWellFormed } = String.prototype;
  function options(value) {
    const sets = create(null);
    let namespace = null, duplicate = false;
    if (value !== null && value !== undefined) {
      const names = object(value).builtins;
      if (names !== undefined) {
        for (const item of object(names)) {
          const key = apply(toWellFormed, `${item}`, []);
          if (sets[key]) duplicate = true;
          sets[key] = true;
        }
      }
      const constants = value.importedStringConstants;
      if (constants !== null && constants !== undefined) {
        namespace = apply(toWellFormed, `${constants}`, []);
      }
    }
    return { strings: !!sets["js-string"], namespace, duplicate };
  }
  function parse(op, bytes, flags) {
    // Check the BufferSource even if no module could satisfy the options.
    if (flags.duplicate) {
      const valid = check(bridge(VALIDATE, bytes));
      if (op === VALIDATE) return 0;
      return valid ? INVALID_BUILTIN : INVALID_MODULE;
    }
    return bridge(op, bytes, flags.strings, flags.namespace);
  }
  function builtins(id, flags) {
    // The bridge checked signatures before publishing the module.
    const hidden = create(null);
    if (!flags.strings && flags.namespace === null) return hidden;
    const n = bridge(IMPORT_COUNT, id);
    for (let i = 0; i < n; i++) {
      const module = name(id, IMPORT_MODULE, i);
      if (module === flags.namespace) {
        hidden[i] = name(id, IMPORT_NAME, i);
      } else if (flags.strings && module === "wasm:js-string") {
        const entry = strings[name(id, IMPORT_NAME, i)];
        if (entry) hidden[i] = entry;
      }
    }
    return hidden;
  }

  // Core binary encodings for the private helper and constructor modules.
  const TYPE_SECTION = 1,
    FUNCTION_SECTION = 3,
    TABLE_SECTION = 4,
    MEMORY_SECTION = 5;
  const GLOBAL_SECTION = 6,
    EXPORT_SECTION = 7,
    CODE_SECTION = 10,
    TAG_SECTION = 13;
  const ARRAY_TYPE = 0x5e,
    FUNCTION_TYPE = 0x60,
    REF_NULL_TYPE = 0x63,
    REF_TYPE = 0x64;
  const PACKED_I16 = 0x77, END = 0x0b, LOCAL_GET = 0x20, REF_NULL = 0xd0;
  const I32_CONST = 0x41, I64_CONST = 0x42, F32_CONST = 0x43, F64_CONST = 0x44;
  const GC = 0xfb, ARRAY_GET_U = 0x0d, ARRAY_SET = 0x0e, ARRAY_LEN = 0x0f;
  const EXTERN_CONVERT_ANY = 0x1b, REF_I31 = 0x1c;
  const LEB_BITS = 7n, LEB_MORE = 0x80, LEB_MASK = 0x7fn;
  function moduleHeader() {
    return list(0, 97, 115, 109, 1, 0, 0, 0); // "\0asm", binary version 1
  }
  function sized(bytes, body) {
    unsigned(bytes, body.length);
    append(bytes, body);
  }
  function section(bytes, id, body) {
    bytes[bytes.length] = id;
    sized(bytes, body);
  }

  // Keep Wasm GC arrays opaque. Use ordinary validated code with (array
  // (mut i16)) to read and write UTF-16, subject to store type and fuel checks.
  let arrays;
  function arrayOps() {
    if (!arrays) {
      const bytes = moduleHeader();
      section(bytes, TYPE_SECTION, [
        4,
        ARRAY_TYPE,
        PACKED_I16,
        1,
        FUNCTION_TYPE,
        1,
        REF_NULL_TYPE,
        0,
        1,
        I32,
        FUNCTION_TYPE,
        2,
        REF_NULL_TYPE,
        0,
        I32,
        1,
        I32,
        FUNCTION_TYPE,
        3,
        REF_NULL_TYPE,
        0,
        I32,
        I32,
        0,
      ]);
      section(bytes, FUNCTION_SECTION, [3, 1, 2, 3]);
      section(bytes, EXPORT_SECTION, [
        3,
        3,
        108,
        101,
        110,
        FUNC,
        0, // len
        3,
        103,
        101,
        116,
        FUNC,
        1, // get
        3,
        115,
        101,
        116,
        FUNC,
        2, // set
      ]);
      const code = list(3);
      sized(code, [0, LOCAL_GET, 0, GC, ARRAY_LEN, END]);
      sized(code, [0, LOCAL_GET, 0, LOCAL_GET, 1, GC, ARRAY_GET_U, 0, END]);
      sized(code, [
        0,
        LOCAL_GET,
        0,
        LOCAL_GET,
        1,
        LOCAL_GET,
        2,
        GC,
        ARRAY_SET,
        0,
        END,
      ]);
      section(bytes, CODE_SECTION, code);
      const instance = new Instance(new Module(new Uint8Array(bytes)));
      arrays = slot(instance, INSTANCE).exports;
    }
    return arrays;
  }
  function trap() {
    throw new RuntimeError("invalid WebAssembly string operation");
  }
  function string(value) {
    if (typeof value !== "string") trap();
    return value;
  }
  function at(method, s, i) {
    if ((i >>> 0) >= string(s).length) trap();
    return apply(method, s, [i >>> 0]);
  }
  function fromArray(array, start, end) {
    start >>>= 0;
    end >>>= 0;
    const ops = arrayOps();
    if (array === null || start > end || end > ops.len(array)) trap();
    let result = "";
    for (let i = start; i < end; i++) result += fromCharCode(ops.get(array, i));
    return result;
  }
  function intoArray(s, array, start) {
    start >>>= 0;
    const n = string(s).length, ops = arrayOps();
    if (array === null || start + n > ops.len(array)) trap();
    for (let i = 0; i < n; i++)
      ops.set(array, start + i, apply(charCodeAt, s, [i]));
    return n;
  }
  const strings = {
    __proto__: null,
    test: s => typeof s === "string",
    cast: string,
    fromCharCodeArray: fromArray,
    intoCharCodeArray: intoArray,
    fromCharCode,
    fromCodePoint,
    charCodeAt: (s, i) => at(charCodeAt, s, i),
    codePointAt: (s, i) => at(codePointAt, s, i),
    length: s => string(s).length,
    concat: (a, b) => string(a) + string(b),
    substring: (s, a, b) => {
      string(s);
      return (a >>> 0) > (b >>> 0)
        ? ""
        : apply(substring, s, [a >>> 0, b >>> 0]);
    },
    equals: (a, b) => {
      if (a !== null) string(a);
      if (b !== null) string(b);
      return a === b;
    },
    compare: (a, b) => string(a) < string(b) ? -1 : a === b ? 0 : 1,
  };

  class Module extends null {
    constructor(bytes, compileOptions = undefined) {
      check(bridge(BUFFER_SOURCE, bytes));
      const flags = options(compileOptions);
      const receiver = create(prototype(new.target, Module, "Module"));
      const id = check(parse(PARSE, bytes, flags));
      const hidden = builtins(id, flags);
      record(receiver, MODULE, id).hidden = hidden;
      return receiver;
    }
    static imports(module) {
      return entries(module, true);
    }
    static exports(module) {
      return entries(module, false);
    }
    static customSections(module, sectionName) {
      const id = slot(module, MODULE).id;
      if (arguments.length < 2)
        throw new TypeError("Module.customSections: missing section name");
      const key = `${sectionName}`;
      const result = list(), count = bridge(CUSTOM_COUNT, id);
      for (let i = 0; i < count; i++) {
        if (key !== name(id, CUSTOM_NAME, i)) continue;
        const size = bridge(CUSTOM_LENGTH, id, i);
        const buffer = new ArrayBuffer(size);
        check(bridge(CUSTOM_COPY, id, i, buffer));
        result[result.length] = buffer;
      }
      return setPrototypeOf(result, arrayPrototype);
    }
  }

  function signature(op, a, b, side) {
    const result = list();
    for (let j = 0;; j++) {
      const type = bridge(op, a, b, side, j);
      if (type < 0) return result;
      result[j] = type;
    }
  }
  // WebAssembly JS API §5.6 uses the callback's associated realm, not its
  // target's. Importing a revoked callable proxy must not invoke or unwrap it.
  // Resolve original intrinsics directly, never through guest properties.
  function callbackRealm(fn) {
    const Type = bridge(CALLBACK_INTRINSIC, fn, CALLBACK_TYPE_ERROR);
    if (Type === TypeError) return local;
    return {
      __proto__: null,
      TypeError: Type,
      apply: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_APPLY),
      asIntN: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_AS_INT_N),
      toNumber: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_TO_NUMBER),
      get: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_GET),
      Object: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_OBJECT),
      functionPrototype: bridge(
        CALLBACK_INTRINSIC,
        fn,
        CALLBACK_FUNCTION_PROTOTYPE,
      ),
      Proxy: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_PROXY),
      Array: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_ARRAY),
      Error: bridge(CALLBACK_INTRINSIC, fn, CALLBACK_ERROR),
    };
  }
  // Only global imports use this marker. Function imports use negative keys.
  const RAW_GLOBAL = -1;
  function collectImport(args, pending, id, i, value, builtin) {
    const kind = bridge(IMPORT_KIND, id, i);
    const r = getSlot(value);
    if (r && r.kind === kind) {
      args[args.length] = r.id;
      return;
    }
    if (kind === FUNC && typeof value === "function") {
      pending[pending.length] = {
        __proto__: null,
        position: args.length,
        builtin,
        fn: value,
        realm: callbackRealm(value),
        params: signature(IMPORT_SIGNATURE, id, i, PARAMETERS),
        results: signature(IMPORT_SIGNATURE, id, i, RESULTS),
      };
      args[args.length] = undefined;
      return;
    }
    if (kind === GLOBAL) {
      const type = bridge(IMPORT_TYPE, id, i);
      const base = type & TYPE_MASK;
      if (
        base === V128
        || (base === I64 && typeof value !== "bigint")
        || (base >= F64 && base !== I64 && typeof value !== "number")
      ) {
        throw new LinkError("incompatible imported WebAssembly global");
      }
      try {
        args[args.length] = RAW_GLOBAL;
        encode(args, type, value, i, local, pending);
        return;
      } catch (error) {
        if (getPrototypeOf(error) === TypeError.prototype) {
          throw new LinkError("incompatible imported WebAssembly global");
        }
        throw error;
      }
    }
    throw new LinkError("incompatible WebAssembly import");
  }
  class Instance extends null {
    constructor(module, imports = undefined) {
      const m = slot(module, MODULE), id = m.id;
      if (imports !== undefined) object(imports);
      const receiver = create(prototype(new.target, Instance, "Instance"));
      const args = list(INSTANTIATE, id), pending = list();
      const count = bridge(BEGIN_IMPORT_CHECKS, id);
      if (count && imports === undefined) {
        throw new TypeError("WebAssembly.Instance: missing imports");
      }
      for (let i = 0; i < count; i++) {
        const hidden = m.hidden[i];
        let value = hidden;
        if (hidden === undefined) {
          const group = object(imports[name(id, IMPORT_MODULE, i)]);
          value = group[name(id, IMPORT_NAME, i)];
        }
        collectImport(args, pending, id, i, value, hidden !== undefined);
      }
      // Import getters can instantiate other modules. Assign keys after
      // the last getter so nested instantiations keep their own callbacks.
      for (let i = 0; i < pending.length; i++) {
        args[pending[i].position] = -(callbacks.length + i);
      }
      if (pending.refs) assignExternIds(args, pending.refs);
      const instance = run(args, undefined, false, local, pending);
      const exports = create(null);
      const length = bridge(EXPORT_COUNT, id);
      for (let i = 0; i < length; i++) {
        const kind = bridge(EXPORT_KIND, id, i);
        exports[name(id, EXPORT_NAME, i)] = wrap(
          kind,
          bridge(EXPORT_ADDRESS, instance, i),
        );
      }
      record(receiver, INSTANCE, instance).exports = freeze(exports);
      return receiver;
    }
    get exports() {
      return slot(this, INSTANCE).exports;
    }
  }

  const api = {
    get JSTag() {
      return jsTag;
    },
    validate(bytes, compileOptions = undefined) {
      return check(parse(VALIDATE, bytes, options(compileOptions))) === 1;
    },
    async compile(bytes, compileOptions = undefined) {
      return new Module(bytes, compileOptions);
    },
    async instantiate(source, imports = undefined, compileOptions = undefined) {
      const r = getSlot(source);
      if (r && r.kind === MODULE) return new Instance(source, imports);
      const module = new Module(source, compileOptions);
      // Copy source bytes now, but do not touch imports until the next job.
      await 0;
      return { module, instance: new Instance(module, imports) };
    },
  };
  // Keep async scheduling without exposing AsyncFunction.prototype on the API.
  setPrototypeOf(api.compile, Function.prototype);
  setPrototypeOf(api.instantiate, Function.prototype);

  // Map uses SameValueZero. Preserve the sign of JS -0 across the boundary.
  function externKey(value) {
    return is(value, -0) ? minusZero : value;
  }
  function assignExternIds(args, refs) {
    // Nested getters may already have interned a value. Reserve a single
    // tentative key for each remaining value, including duplicate imports.
    const added = new Map();
    let next = externValues.length;
    for (let i = 0; i < refs.length; i++) {
      const entry = refs[i], key = externKey(entry.value);
      let id = getExtern(key);
      if (id === undefined) id = apply(mapGet, added, [key]);
      if (id === undefined) {
        id = next++;
        apply(mapSet, added, [key, id]);
        entry.id = id;
        entry.key = key;
      }
      args[entry.position] = id;
    }
  }
  function externId(value) {
    const key = externKey(value);
    let id = getExtern(key);
    if (id === undefined) {
      id = externValues.length;
      externValues[id] = value;
      setExtern(key, id);
    }
    return id;
  }
  function exposed(type, Type = TypeError) {
    const base = type & TYPE_MASK;
    if (base === V128 || base === EXN || base === NOEXN) {
      throw new Type("JavaScript cannot represent this WebAssembly type");
    }
    return base;
  }
  function defaultValue(type) {
    if (type & NON_NULL)
      throw new TypeError("missing value for a non-nullable reference");
    const base = exposed(type);
    if (base === I64) return 0n;
    if (base >= F64) return 0;
    return base === EXTERN ? undefined : null;
  }
  function encode(args, type, value, index, realm = local, pending) {
    let tag = exposed(type, realm.TypeError), lo = 0, hi = 0;
    // With one argument Math.max performs ToNumber and preserves -0. Unlike
    // Number(), it also rejects BigInt, and runs conversion in its own realm.
    if (realm !== local && (tag === I32 || tag === F32 || tag === F64)) {
      value = realm.toNumber(value);
    }
    if (tag === I32) lo = (+value) | 0;
    else if (tag === I64) {
      const signed = realm.asIntN(I64_BITS, value);
      lo = Number(signed & WORD_MASK);
      hi = Number((signed >> WORD_BITS) & WORD_MASK);
    } else if (tag === F32) lo = fround(+value);
    else if (tag === F64) lo = +value;
    else if (value === null && !(type & NON_NULL)) tag = NULL;
    else {
      const r = getSlot(value);
      if (value === null)
        throw new realm.TypeError("WebAssembly reference cannot be null");
      if (tag === FUNCREF && r && r.kind === FUNC) lo = r.id;
      else if (
        (tag === ANY || tag === EQ || tag === I31 || tag === EXTERN)
        && typeof value === "number" && is(value, (value << 1) >> 1)
      ) {
        hi = tag === EXTERN ? WRAP_EXTERN : 0;
        tag = I31;
        lo = value & I31_PAYLOAD;
      } else if (
        r && (r.kind === STRUCT || r.kind === ARRAY)
        && (tag === ANY || tag === EQ || tag === EXTERN || tag === r.kind)
      ) {
        hi = tag === EXTERN ? WRAP_EXTERN : 0;
        tag = r.kind;
        lo = r.id;
      } else if (tag === ANY || tag === EXTERN) {
        if (pending) {
          const refs = pending.refs || (pending.refs = list());
          refs[refs.length] = {
            __proto__: null,
            value,
            position: args.length + SLOT_LOW,
          };
        } else lo = externId(value);
      } else throw new realm.TypeError("incompatible WebAssembly reference");
    }
    // A broad kind check cannot distinguish two function signatures or GC
    // types. Reject a mismatch before converting the next value or checking
    // a table bound. The store owns the signature of a suspended callback.
    if (index !== undefined && (type & CONCRETE) && tag !== NULL) {
      const op = args[0];
      check(
        bridge(
          CHECK_OPERAND,
          op,
          op === RESUME ? 0 : args[1],
          index,
          tag,
          lo,
          hi,
        ),
        realm.TypeError,
      );
    }
    args[args.length] = tag;
    args[args.length] = lo;
    args[args.length] = hi;
  }
  function read(i, realm = local) {
    const tag = exposed(bridge(SLOT, i, SLOT_TAG), realm.TypeError),
      lo = bridge(SLOT, i, SLOT_LOW);
    if (tag === I64)
      return (BigInt(bridge(SLOT, i, SLOT_HIGH) | 0) << WORD_BITS) | BigInt(lo);
    if (tag >= F64) return lo;
    if (tag === NULL) return null;
    if (tag === I31) return (lo << 1) >> 1;
    if (tag === EXTERN || tag === ANY) return externValues[lo];
    return wrap(tag === FUNCREF ? FUNC : tag, lo, realm);
  }
  function values(count, realm) {
    const result = realm === local
      ? list()
      : setPrototypeOf(new realm.Array(count), null);
    for (let i = 0; i < count; i++) result[i] = read(i, realm);
    return result;
  }
  function items(input, realm = local) {
    const result = list();
    if (realm === local) {
      for (const value of input) result[result.length] = value;
      return result;
    }
    // The iterator lookup, calls (including proxy argument arrays) and
    // protocol errors must all use the callback's realm. Read @@iterator
    // once and finish iteration before converting any individual result.
    const empty = list();
    if (input === null || input === undefined)
      throw new realm.TypeError("expected iterable");
    const method = realm.get(realm.Object(input), iterator, input);
    const iter = object(realm.apply(method, input, empty), realm.TypeError);
    const next = realm.get(iter, "next");
    while (true) {
      const step = object(realm.apply(next, iter, empty), realm.TypeError);
      if (realm.get(step, "done")) break;
      result[result.length] = realm.get(step, "value");
    }
    return result;
  }
  function sequence(types, items, args, realm = local) {
    if (items.length !== types.length)
      throw new realm.TypeError("wrong value count for this signature");
    for (let i = 0; i < types.length; i++)
      encode(args, types[i], items[i], i, realm);
  }
  function checkSignature(params, results, Type = TypeError) {
    for (let i = 0; i < params.length; i++) exposed(params[i], Type);
    for (let i = 0; i < results.length; i++) exposed(results[i], Type);
  }
  function callback(entry, input) {
    const types = entry.results;
    const result = entry.realm.apply(entry.fn, undefined, input);
    const args = list(RESUME);
    if (types.length === 1) encode(args, types[0], result, 0, entry.realm);
    else if (types.length > 1)
      sequence(types, items(result, entry.realm), args, entry.realm);
    return args;
  }
  function run(args, results, simple, realm = local, pending) {
    const base = bridge(DEPTH);
    try {
      while (true) {
        syncMemories(MEMORY_IN);
        const status = apply(bridge, undefined, args);
        if (pending) {
          // Active segments can expose functions even if start traps.
          // Commit before entering any callbacks, including start itself.
          if (
            status >= SUCCESS || status === TRAP || status === THROWN
            || status === NOTIFY
          ) {
            for (let i = 0; i < pending.length; i++)
              callbacks[callbacks.length] = pending[i];
            const refs = pending.refs;
            for (let i = 0; refs && i < refs.length; i++) {
              const entry = refs[i];
              if (entry.id !== undefined) {
                externValues[entry.id] = entry.value;
                setExtern(entry.key, entry.id);
              }
            }
          }
          pending = undefined;
        }
        // The next native entry can overwrite all visible slots. Capture
        // this step's result before refreshing any JS memory mirrors.
        let memory, offset, limit, entry, input, failure;
        try {
          if (status === SUCCESS) {
            if (!results) return bridge(LAST_INSTANCE);
            if (simple) return bridge(SLOT, 0, SLOT_LOW);
            if (results.length === 1) return read(0, realm);
            if (results.length > 1)
              return setPrototypeOf(
                values(results.length, realm),
                realm.Array.prototype,
              );
            return;
          }
          if (status === NOTIFY) {
            memory = bridge(SLOT, 0, NOTIFY_MEMORY);
            offset = bridge(SLOT, 0, NOTIFY_OFFSET);
            limit = bridge(SLOT, 0, NOTIFY_LIMIT);
          } else if (status === THROWN) {
            failure = bridge(LAST_EXN);
          } else if (status > 0) {
            entry = callbacks[status];
            try {
              checkSignature(
                entry.params,
                entry.results,
                entry.realm.TypeError,
              );
              input = values(entry.params.length, entry.realm);
            } catch (error) {
              failure = error;
            }
          }
        } finally {
          syncMemories(MEMORY_OUT);
        }
        if (status === NOTIFY) {
          // Only the exposed prefix can have local waitAsync registrations.
          const wrapper = cached[MEMORY + ":" + memory];
          const r = wrapper && getSlot(wrapper);
          const count = r && offset < r.size
            ? notify(new Int32Array(r.buffer, offset, 1), 0, limit)
            : 0;
          args = list(RESUME);
          encode(args, I32, count);
        } else {
          if (status === THROWN) throw exception(failure, realm);
          if (status === TRAP && realm !== local) {
            const proto = fallback(realm.Error.prototype, "RuntimeError", true);
            throw setPrototypeOf(new realm.Error("WebAssembly trap"), proto);
          }
          if (status < 0) return check(status, realm.TypeError);
          try {
            if (!input) throw failure;
            args = callback(entry, input);
          } catch (error) {
            const r = getSlot(error);
            if (entry.builtin) args = list(THROW, BUILTIN_TRAP);
            else if (r && r.kind === EXCEPTION) args = list(THROW, r.id);
            else {
              const payload = list(EXN_NEW, slot(jsTag, TAG).id);
              encode(payload, EXTERN, error);
              args = list(THROW, check(apply(bridge, undefined, payload)));
            }
          }
        }
        args[args.length] = base;
      }
    } catch (error) {
      // A call-depth error can interrupt preparation of a reply.
      // Unwind directly, without another JS helper frame.
      bridge(ABANDON, base);
      throw error;
    }
  }
  function exportedFunction(id, realm) {
    const params = signature(SIGNATURE, FUNC, id, PARAMETERS);
    const results = signature(SIGNATURE, FUNC, id, RESULTS);
    // Zero-argument calls can share their immutable request even on reentry.
    // Numeric results have a known slot representation.
    const simple = params.length === 0 && results.length === 1
      && (results[0] === I32 || results[0] === F32 || results[0] === F64);
    const request = simple ? list(CALL, id) : null;
    const fn = simple
      ? () => run(request, results, true, realm)
      : (...input) => {
        checkSignature(params, results, realm.TypeError);
        const args = list(CALL, id);
        for (let i = 0; i < params.length; i++) {
          encode(
            args,
            params[i],
            i < input.length ? input[i] : undefined,
            i,
            realm,
          );
        }
        return run(args, results, false, realm);
      };
    property(fn, "name", "" + bridge(FUNCTION_INDEX, id), false);
    property(fn, "length", params.length, false);
    if (realm === local) return fn;
    // Give the public callable its own associated realm while keeping
    // the store and native binding in this private closure.
    return new realm.Proxy(
      setPrototypeOf(fn, realm.functionPrototype),
      create(null),
    );
  }

  // Aliased exports, imported objects, and e.g. table.get must return the same wrapper.
  function bind(object, kind, id) {
    const r = record(object, kind, id);
    if (kind === GLOBAL) r.type = bridge(GLOBAL_TYPE, id);
    if (kind === TABLE) r.type = bridge(TABLE_TYPE, id);
    if (kind === MEMORY) {
      const flags = bridge(MEMORY_FLAGS, id);
      r.wide = (flags & WIDE_ADDRESS) !== 0;
      r.shared = (flags & SHARED_MEMORY) !== 0;
    }
    if (kind === TAG) r.params = signature(SIGNATURE, TAG, id, PARAMETERS);
    // A call-depth error can interrupt any of the calls above. Only a
    // fully initialized wrapper may be returned by a subsequent lookup.
    cached[kind + ":" + id] = object;
    return r;
  }
  // Exported GC objects throw on writes and deletes, even in sloppy code.
  // Non-callable traps make GetMethod throw in the caller's realm instead
  // of exposing this bridge's TypeError. The other two operations return
  // false, including a request to keep the existing null prototype.
  const opaque = freeze({
    __proto__: null,
    set: false,
    deleteProperty: false,
    setPrototypeOf: () => false,
    preventExtensions: () => false,
  });
  function wrap(kind, id, realm = local) {
    let object = cached[kind + ":" + id];
    if (object === undefined) {
      if (kind === FUNC) object = exportedFunction(id, realm);
      else if (kind === EXCEPTION && realm !== local) {
        const proto = fallback(realm.Object.prototype, "Exception", false);
        object = setPrototypeOf(new realm.Object(), proto);
      } else if (kind === ARRAY || kind === STRUCT) {
        object = new Proxy(freeze(create(null)), opaque);
      } else object = create(prototypes[kind]);
      bind(object, kind, id);
    }
    return object;
  }

  // Constructors allocate in the same validated store as Wasm declarations.
  // These modules contain a single exported definition and no executable code.
  const modules = create(null);
  function unsigned(bytes, value) {
    let n = BigInt(value);
    while (n > LEB_MASK) {
      bytes[bytes.length] = Number(n & LEB_MASK) | LEB_MORE;
      n >>= LEB_BITS;
    }
    bytes[bytes.length] = Number(n);
  }
  function append(bytes, other) {
    for (let i = 0; i < other.length; i++) bytes[bytes.length] = other[i];
  }
  function definition(kind, key, body) {
    const label = kind + ":" + key;
    if (modules[label] !== undefined) return modules[label];
    const bytes = moduleHeader();
    const idSection = kind === TAG ? TYPE_SECTION : kind === TABLE
      ? TABLE_SECTION
      : kind === MEMORY
      ? MEMORY_SECTION
      : GLOBAL_SECTION;
    section(bytes, idSection, body);
    if (kind === TAG) section(bytes, TAG_SECTION, [1, 0, 0]);
    section(bytes, EXPORT_SECTION, [1, 0, kind, 0]);
    const id = bridge(PARSE, new Uint8Array(bytes));
    if (id === INVALID_MODULE && (kind === TABLE || kind === MEMORY)) {
      throw new RangeError("invalid WebAssembly table or memory size");
    }
    check(id);
    modules[label] = id;
    return id;
  }
  function allocate(module) {
    // No imports, memory writes or start function.
    check(bridge(INSTANTIATE, module));
    return bridge(EXPORT_ADDRESS, bridge(LAST_INSTANCE), 0);
  }
  function valueType(value) {
    const type = types[`${value}`];
    if (type === undefined)
      throw new TypeError("unknown WebAssembly value type");
    return type;
  }
  function newGlobal(type, mutable, value) {
    const args = list(GLOBAL_NEW, 0);
    encode(args, type, value);
    const body = list(1);
    if (type & NON_NULL) body[body.length] = REF_TYPE;
    append(body, [type & TYPE_MASK, mutable ? 1 : 0]);
    if (type & NON_NULL) {
      const base = type & TYPE_MASK;
      if (base !== ANY && base !== EQ && base !== I31 && base !== EXTERN) {
        throw new LinkError(
          "use a WebAssembly.Global for this non-nullable reference",
        );
      }
      // Use ref.i31 (i32.const 0) as the non-null template initializer.
      append(body, [I32_CONST, 0, GC, REF_I31]);
      if (base === EXTERN) append(body, [GC, EXTERN_CONVERT_ANY]);
    } else if (type >= F64) {
      if (type === F64) append(body, [F64_CONST, 0, 0, 0, 0, 0, 0, 0, 0]);
      else if (type === F32) append(body, [F32_CONST, 0, 0, 0, 0]);
      else append(body, [type === I64 ? I64_CONST : I32_CONST, 0]);
    } else append(body, [REF_NULL, type]);
    body[body.length] = END;
    args[1] = definition(GLOBAL, type + ":" + mutable, body);
    return check(apply(bridge, undefined, args));
  }
  function globalValue(receiver) {
    const r = slot(receiver, GLOBAL);
    exposed(r.type);
    check(bridge(GLOBAL_GET, r.id));
    return read(0);
  }
  class Global extends null {
    constructor(descriptor, value = undefined) {
      const mutable = !!object(descriptor).mutable;
      const type = valueType(descriptor.value);
      const receiver = create(prototype(new.target, Global, "Global"));
      if (value === undefined) value = defaultValue(type);
      bind(receiver, GLOBAL, newGlobal(type, mutable, value));
      return receiver;
    }
    get value() {
      return globalValue(this);
    }
    set value(value) {
      const r = slot(this, GLOBAL);
      if (!(r.type & MUTABLE))
        throw new TypeError("cannot set an immutable WebAssembly global");
      const args = list(GLOBAL_SET, r.id);
      encode(args, r.type, value);
      check(apply(bridge, undefined, args));
    }
    valueOf() {
      return globalValue(this);
    }
  }

  function isCallable(value) {
    // An Annex B HTMLDDA host callable reports "undefined" but is an object.
    return typeof value === "function"
      || (typeof value === "undefined" && value !== undefined);
  }
  function primitive(value) {
    return value === null || (typeof value !== "object" && !isCallable(value));
  }
  // Web IDL's ToBigInt rejects Numbers, unlike the BigInt function, and
  // does not truncate before the unsigned range check.
  function wideIndex(value) {
    if (!primitive(value)) {
      const method = value[toPrimitive];
      if (method !== undefined && method !== null)
        value = apply(method, value, ["number"]);
      else {
        const obj = value, fn = obj.valueOf;
        if (isCallable(fn)) value = apply(fn, obj, []);
        if (!primitive(value)) value = apply(obj.toString, obj, []);
      }
    }
    if (!primitive(value) || typeof value === "number") {
      throw new TypeError("use a BigInt for an i64 index or size");
    }
    const integer = BigInt(value);
    if (integer < 0n || integer > U64_MAX) {
      throw new TypeError("index or size is outside the unsigned 64-bit range");
    }
    return integer;
  }
  function index(value, wide) {
    if (wide) return wideIndex(value);
    const n = trunc(+value);
    if (!(n >= 0 && n <= U32_MAX)) {
      throw new TypeError("index or size is outside the unsigned 32-bit range");
    }
    return n;
  }
  function bounds(descriptor, kind) {
    const address = descriptor.address;
    const type = address === undefined ? "i32" : `${address}`;
    if (type !== "i32" && type !== "i64")
      throw new TypeError("address must be 'i32' or 'i64'");
    const wide = type === "i64";
    const min = index(descriptor.initial, wide);
    const maximum = descriptor.maximum;
    const max = maximum === undefined ? undefined : index(maximum, wide);
    const shared = kind === MEMORY && !!descriptor.shared;
    return { min, max, shared, wide };
  }
  function boundedModule(kind, element, { min, max, shared, wide }) {
    if (max !== undefined && min > max)
      throw new RangeError("initial size exceeds maximum");
    if (shared && max === undefined)
      throw new TypeError("shared memory requires a maximum size");
    const body = kind === TABLE ? list(1, element) : list(1);
    const flags = (wide ? WIDE_ADDRESS : 0) | (shared ? SHARED_MEMORY : 0)
      | (max === undefined ? 0 : HAS_MAXIMUM);
    body[body.length] = flags;
    unsigned(body, min);
    if (max !== undefined) unsigned(body, max);
    return definition(
      kind,
      element + ":" + flags + ":" + min + ":" + max,
      body,
    );
  }
  function tableWrite(op, r, x, value) {
    const n = index(x, r.type & WIDE);
    const args = list(op, r.id, Number(n));
    encode(args, r.type, value === undefined ? defaultValue(r.type) : value, 0);
    if (n > Number.MAX_SAFE_INTEGER) {
      throw new RangeError(
        "table index or size exceeds the safe integer range",
      );
    }
    return check(apply(bridge, undefined, args));
  }
  class Table extends null {
    constructor(descriptor, value = undefined) {
      const type = valueType(object(descriptor).element);
      if (type !== FUNCREF && type !== EXTERN) {
        throw new TypeError(
          "WebAssembly.Table: element must be 'anyfunc' or 'externref'",
        );
      }
      const limits = bounds(descriptor, TABLE);
      const receiver = create(prototype(new.target, Table, "Table"));
      const module = boundedModule(TABLE, type, limits);
      const args = list(TABLE_SET, 0, 0);
      encode(args, type, value === undefined ? defaultValue(type) : value);
      const id = allocate(module);
      if (args[3] !== NULL) {
        const length = bridge(TABLE_LENGTH, id);
        args[1] = id;
        for (let i = 0; i < length; i++) {
          args[2] = i;
          check(apply(bridge, undefined, args));
        }
      }
      bind(receiver, TABLE, id);
      return receiver;
    }
    get length() {
      const r = slot(this, TABLE);
      const n = bridge(TABLE_LENGTH, r.id);
      return r.type & WIDE ? BigInt(n) : n;
    }
    grow(delta, value = undefined) {
      const r = slot(this, TABLE);
      const n = tableWrite(TABLE_GROW, r, delta, value);
      return r.type & WIDE ? BigInt(n) : n;
    }
    get(x) {
      const r = slot(this, TABLE);
      const n = index(x, r.type & WIDE);
      if (n >= bridge(TABLE_LENGTH, r.id))
        throw new RangeError("Table.get: index out of bounds");
      check(bridge(TABLE_GET, r.id, Number(n)));
      return read(0);
    }
    set(x, value = undefined) {
      tableWrite(TABLE_SET, slot(this, TABLE), x, value);
    }
  }

  // After entering Wasm we must be able to invalidate every stale view,
  // even at the JS call limit. Use the same call depth in both directions
  // and leave replacement allocation (which can throw) to the getter.
  function syncMemories(direction, single) {
    const count = single ? 1 : memories.length;
    for (let i = 0; i < count; i++) {
      const r = single || memories[i];
      if (!r.buffer) continue;
      if (
        direction === MEMORY_OUT && !r.shared
        && bridge(MEMORY_GENERATION, r.id) !== r.generation
      ) {
        bridge(DETACH, r.buffer, r.id);
        r.buffer = undefined;
      } else {
        check(bridge(direction, r.id, r.buffer, r.size));
      }
    }
  }
  class Memory extends null {
    constructor(descriptor) {
      const limits = bounds(object(descriptor), MEMORY);
      const receiver = create(prototype(new.target, Memory, "Memory"));
      bind(receiver, MEMORY, allocate(boundedModule(MEMORY, 0, limits)));
      return receiver;
    }
    get buffer() {
      const r = slot(this, MEMORY);
      if (r.buffer && !r.shared) return r.buffer;
      const generation = bridge(MEMORY_GENERATION, r.id);
      if (generation !== r.generation) {
        const size = bridge(MEMORY_PAGES, r.id) * PAGE_BYTES;
        const buffer = r.shared
          ? freeze(new SharedArrayBuffer(size))
          : new ArrayBuffer(size);
        if (r.shared) {
          // Older aliases may have received writes since growth.
          syncMemories(MEMORY_IN, r);
          bridge(ALIAS_SHARED, r.buffer, buffer, r.id);
        }
        check(bridge(MEMORY_OUT, r.id, buffer, size));
        if (r.generation === undefined) memories[memories.length] = r;
        r.buffer = buffer;
        r.size = size;
        r.generation = generation;
      }
      return r.buffer;
    }
    grow(delta) {
      const r = slot(this, MEMORY);
      const amount = Number(index(delta, r.wide));
      if (amount > Number.MAX_SAFE_INTEGER) {
        throw new RangeError(
          "Memory.grow: page count exceeds the safe integer range",
        );
      }
      syncMemories(MEMORY_IN, r);
      const previous = check(bridge(MEMORY_GROW, r.id, amount));
      syncMemories(MEMORY_OUT, r);
      return r.wide ? BigInt(previous) : previous;
    }
  }

  class Tag extends null {
    constructor(descriptor) {
      const params = list();
      let key = "";
      for (const value of object(object(descriptor).parameters)) {
        const type = valueType(value);
        params[params.length] = type;
        key += ":" + type;
      }
      const receiver = create(prototype(new.target, Tag, "Tag"));
      const body = list(1, FUNCTION_TYPE);
      unsigned(body, params.length);
      append(body, params);
      body[body.length] = 0;
      bind(receiver, TAG, allocate(definition(TAG, key, body)));
      return receiver;
    }
  }
  function exception(id, realm = local) {
    const tag = bridge(EXN_TAG, id);
    if (tag === slot(jsTag, TAG).id) {
      check(bridge(EXN_READ, id));
      return read(0, realm);
    }
    return wrap(EXCEPTION, id, realm);
  }
  class Exception extends null {
    constructor(tag, payload, options = undefined) {
      const r = slot(tag, TAG);
      const payloadValues = items(object(payload));
      if (options !== undefined && options !== null) object(options).traceStack;
      const receiver = create(prototype(new.target, Exception, "Exception"));
      if (tag === jsTag)
        throw new TypeError(
          "WebAssembly.Exception: cannot use WebAssembly.JSTag",
        );
      const args = list(EXN_NEW, r.id);
      sequence(r.params, payloadValues, args);
      bind(receiver, EXCEPTION, check(apply(bridge, undefined, args)));
      return receiver;
    }
    get stack() {
      slot(this, EXCEPTION);
      return undefined;
    }
    is(tag) {
      const id = slot(this, EXCEPTION).id;
      return bridge(EXN_TAG, id) === slot(tag, TAG).id;
    }
    getArg(tag, i) {
      const id = slot(this, EXCEPTION).id, r = slot(tag, TAG);
      const n = index(i, false);
      if (bridge(EXN_TAG, id) !== r.id)
        throw new TypeError("Exception.getArg: tag does not match");
      if (n >= r.params.length)
        throw new RangeError("Exception.getArg: index out of bounds");
      exposed(r.params[n]);
      check(bridge(EXN_READ, id));
      return read(n);
    }
  }

  const prototypes = [
    null,
    Table.prototype,
    Memory.prototype,
    Global.prototype,
    Tag.prototype,
    Module.prototype,
    Instance.prototype,
    Exception.prototype,
  ];
  const jsTag = new Tag({ parameters: ["externref"] });
  property(api, Symbol.toStringTag, "WebAssembly", false);
  for (const ctor of [CompileError, LinkError, RuntimeError]) {
    property(api, ctor.name, ctor, true);
  }
  for (
    const ctor of [Module, Instance, Global, Table, Memory, Tag, Exception]
  ) {
    property(api, ctor.name, ctor, true);
    setPrototypeOf(ctor.prototype, objectPrototype);
    property(
      ctor.prototype,
      Symbol.toStringTag,
      "WebAssembly." + ctor.name,
      false,
    );
    for (const key of Object.getOwnPropertyNames(ctor.prototype)) {
      if (key !== "constructor")
        defineProperty(ctor.prototype, key, { enumerable: true });
    }
  }
  for (const key of ["imports", "exports", "customSections"]) {
    defineProperty(Module, key, { enumerable: true });
  }
  property(globalThis, "WebAssembly", api, true);
})();
