// Run once in a fresh realm, before the embedder runs any guest script.
// The native service only exchanges store-local indices and typed operands.
(() => {
  "use strict";
  const bridge = globalThis.__willclimb;
  delete globalThis.__willclimb;

  // Do not consult guest prototypes for internal lists, records or slot access.
  const { ArrayBuffer, SharedArrayBuffer, BigInt, Number, Error, TypeError, RangeError, Uint8Array, Proxy } = globalThis;
  if (bridge(99, bridge) !== 0) throw new TypeError("WebAssembly service already bound");
  const { create, defineProperty, getPrototypeOf, setPrototypeOf, freeze, is } = Object;
  const { apply, construct } = Reflect;
  const { asIntN } = BigInt;
  const { Int32Array } = globalThis;
  const notify = Atomics.notify;
  const { fround, trunc } = Math;
  const { fromCodePoint } = String;
  const arrayPrototype = Array.prototype, join = arrayPrototype.join;
  const toPrimitive = Symbol.toPrimitive;
  const slots = new WeakMap();
  const getSlot = WeakMap.prototype.get.bind(slots);
  const setSlot = WeakMap.prototype.set.bind(slots);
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
  const TABLE_TYPE = 24, TABLE_LENGTH = 25, TABLE_GROW = 26, TABLE_GET = 27, TABLE_SET = 28;
  const MEMORY_FLAGS = 29, MEMORY_PAGES = 30, MEMORY_GROW = 31;
  const MEMORY_IN = 32, MEMORY_OUT = 33, DETACH = 34;
  const LAST_EXN = 35, EXN_TAG = 36, EXN_READ = 37, EXN_NEW = 38;
  const GLOBAL_NEW = 39, MEMORY_GENERATION = 40, BUILTIN_TYPE = 41, ALIAS_SHARED = 42;

  const FUNC = 0, TABLE = 1, MEMORY = 2, GLOBAL = 3, TAG = 4;
  const MODULE = 5, INSTANCE = 6, EXCEPTION = 7;
  const I32 = 127, I64 = 126, F32 = 125, F64 = 124, V128 = 123;
  const NULL = 113, FUNCREF = 112, EXTERN = 111, ANY = 110, EQ = 109;
  const I31 = 108, STRUCT = 107, ARRAY = 106, EXN = 105, NOEXN = 116;
  const NON_NULL = 128, MUTABLE = 256, WIDE = 256;
  const kinds = ["function", "table", "memory", "global", "tag"];
  const types = {__proto__: null, i32: I32, i64: I64, f32: F32, f64: F64,
                 v128: V128, anyfunc: FUNCREF, externref: EXTERN};

  function list(...values) {
    return setPrototypeOf(values, null);
  }
  function record(object, kind, id) {
    const value = {__proto__: null, kind, id};
    setSlot(object, value);
    return value;
  }
  function slot(object, kind) {
    const value = getSlot(object);
    if (!value || value.kind !== kind) throw new TypeError("Wrong WebAssembly object");
    return value;
  }
  function object(value) {
    if (value === null || (typeof value !== "object" && typeof value !== "function")) {
      throw new TypeError("Expected an object");
    }
    return value;
  }
  function property(target, name, value, writable) {
    defineProperty(target, name, {__proto__: null, value, writable, configurable: true});
  }
  function nativeError(name) {
    function WasmError(message, options = undefined) {
      return construct(Error, [message, options], new.target || WasmError);
    }
    setPrototypeOf(WasmError, Error);
    setPrototypeOf(WasmError.prototype, Error.prototype);
    property(WasmError, "name", name, false);
    property(WasmError.prototype, "name", name, true);
    property(WasmError.prototype, "message", "", true);
    defineProperty(WasmError, "prototype", {writable: false});
    return WasmError;
  }
  const CompileError = nativeError("CompileError");
  const LinkError = nativeError("LinkError");
  const RuntimeError = nativeError("RuntimeError");

  function check(status) {
    if (status >= 0) return status;
    if (status === -1) throw new CompileError("Invalid WebAssembly module");
    if (status === -2) throw new LinkError("Incompatible WebAssembly import");
    if (status === -4) throw new TypeError("Invalid WebAssembly argument");
    if (status === -5) throw new RangeError("WebAssembly bounds exceeded");
    if (status === -6) throw exception(bridge(LAST_EXN));
    throw new RuntimeError("WebAssembly trap");
  }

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
      if (code >= 128) {
        let count = code < 224 ? 1 : code < 240 ? 2 : 3;
        code &= 63 >> count;
        while (count-- > 0) code = (code << 6) | (bytes[j++] & 63);
      }
      points[next++] = code;
      if (next === 256 || j === size) {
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
        ? {module: name(m.id, 0, i), name: name(m.id, 1, i), kind}
        : {name: name(m.id, 2, i), kind};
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
    return {strings: sets["js-string"], namespace, duplicate};
  }
  function builtins(id, flags) {
    if (flags.duplicate) return null;
    const hidden = create(null);
    if (!flags.strings && flags.namespace === null) return hidden;
    const n = bridge(IMPORT_COUNT, id);
    for (let i = 0; i < n; i++) {
      const module = name(id, 0, i);
      if (module === flags.namespace) {
        if (bridge(IMPORT_KIND, id, i) !== GLOBAL ||
            (bridge(IMPORT_TYPE, id, i) & ~NON_NULL) !== EXTERN) return null;
        hidden[i] = name(id, 1, i);
      } else if (flags.strings && module === "wasm:js-string") {
        const entry = strings[name(id, 1, i)];
        if (!entry) continue;
        if (bridge(IMPORT_KIND, id, i) !== FUNC || bridge(BUILTIN_TYPE, id, i) !== 1) return null;
        const params = signature(IMPORT_SIGNATURE, id, i, 0);
        const results = signature(IMPORT_SIGNATURE, id, i, 1);
        if (results.length !== 1 || results[0] !== entry[1] || params.length !== entry.length - 2) {
          return null;
        }
        for (let j = 0; j < params.length; j++) {
          if (params[j] !== entry[j + 2]) return null;
        }
        hidden[i] = entry[0];
      }
    }
    return hidden;
  }

  // Keep Wasm GC arrays opaque. Use ordinary validated code with (array
  // (mut i16)) to read and write UTF-16, subject to store type and fuel checks.
  let arrays;
  function arrayOps() {
    if (!arrays) {
      const bytes = list(
        0, 97, 115, 109, 1, 0, 0, 0,
        1, 24, 4, 94, 119, 1, // array and three function types
        96, 1, 99, 0, 1, 127,
        96, 2, 99, 0, 127, 1, 127,
        96, 3, 99, 0, 127, 127, 0,
        3, 4, 3, 1, 2, 3,
        7, 19, 3, // exports len, get, set
        3, 108, 101, 110, 0, 0, 3, 103, 101, 116, 0, 1, 3, 115, 101, 116, 0, 2,
        10, 30, 3,
        6, 0, 32, 0, 251, 15, 11,                    // array.len
        9, 0, 32, 0, 32, 1, 251, 13, 0, 11,          // array.get_u
        11, 0, 32, 0, 32, 1, 32, 2, 251, 14, 0, 11   // array.set
      );
      const instance = new Instance(new Module(new Uint8Array(bytes)));
      arrays = slot(instance, INSTANCE).exports;
    }
    return arrays;
  }
  function trap() { throw new RuntimeError("Invalid string operation"); }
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
    for (let i = 0; i < n; i++) ops.set(array, start + i, apply(charCodeAt, s, [i]));
    return n;
  }
  const STRING = EXTERN | NON_NULL;
  // [implementation, result type, parameter types...]
  const strings = {
    __proto__: null,
    test: [s => typeof s === "string", I32, EXTERN],
    cast: [string, STRING, EXTERN],
    fromCharCodeArray: [fromArray, STRING, ARRAY, I32, I32],
    intoCharCodeArray: [intoArray, I32, EXTERN, ARRAY, I32],
    fromCharCode: [fromCharCode, STRING, I32],
    fromCodePoint: [fromCodePoint, STRING, I32],
    charCodeAt: [(s, i) => at(charCodeAt, s, i), I32, EXTERN, I32],
    codePointAt: [(s, i) => at(codePointAt, s, i), I32, EXTERN, I32],
    length: [s => string(s).length, I32, EXTERN],
    concat: [(a, b) => string(a) + string(b), STRING, EXTERN, EXTERN],
    substring: [(s, a, b) => {
      string(s);
      return (a >>> 0) > (b >>> 0) ? "" : apply(substring, s, [a >>> 0, b >>> 0]);
    }, STRING, EXTERN, I32, I32],
    equals: [(a, b) => {
      if (a !== null) string(a);
      if (b !== null) string(b);
      return a === b;
    }, I32, EXTERN, EXTERN],
    compare: [(a, b) => string(a) < string(b) ? -1 : a === b ? 0 : 1, I32, EXTERN, EXTERN]
  };

  class Module {
    constructor(bytes, compileOptions = undefined) {
      const flags = options(compileOptions);
      const id = check(bridge(PARSE, bytes));
      const hidden = builtins(id, flags);
      if (!hidden) throw new CompileError("Incompatible WebAssembly builtin");
      record(this, MODULE, id).hidden = hidden;
    }
    static imports(module) { return entries(module, true); }
    static exports(module) { return entries(module, false); }
    static customSections(module, sectionName) {
      const id = slot(module, MODULE).id;
      if (arguments.length < 2) throw new TypeError("Missing section name");
      const key = `${sectionName}`;
      const result = list(), count = bridge(CUSTOM_COUNT, id);
      for (let i = 0; i < count; i++) {
        if (key !== name(id, 3, i)) continue;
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
    for (let j = 0; ; j++) {
      const type = bridge(op, a, b, side, j);
      if (type < 0) return result;
      result[j] = type;
    }
  }
  function importAddress(id, i, value, builtin) {
    const kind = bridge(IMPORT_KIND, id, i);
    const r = getSlot(value);
    if (r && r.kind === kind) return r.id;
    if (kind === FUNC && typeof value === "function") {
      const callback = callbacks.length;
      callbacks[callback] = {
        builtin, fn: value, params: signature(IMPORT_SIGNATURE, id, i, 0),
        results: signature(IMPORT_SIGNATURE, id, i, 1)
      };
      return -callback;
    }
    if (kind === GLOBAL) {
      const type = bridge(IMPORT_TYPE, id, i);
      const base = type & 127;
      if (type & MUTABLE || base === V128 ||
          (base === I64 && typeof value !== "bigint") ||
          (base >= F64 && base !== I64 && typeof value !== "number")) {
        throw new LinkError("Incompatible imported global");
      }
      try {
        return newGlobal(type, false, value);
      } catch (error) {
        if (getPrototypeOf(error) === TypeError.prototype) {
          throw new LinkError("Incompatible imported global");
        }
        throw error;
      }
    }
    throw new LinkError("Incompatible WebAssembly import");
  }
  class Instance {
    constructor(module, imports = undefined) {
      const m = slot(module, MODULE), id = m.id;
      if (imports !== undefined) object(imports);
      const args = list(INSTANTIATE, id);
      const count = bridge(IMPORT_COUNT, id);
      if (count && imports === undefined) throw new TypeError("Missing imports");
      for (let i = 0; i < count; i++) {
        const hidden = m.hidden[i];
        let value = hidden;
        if (hidden === undefined) {
          const group = object(imports[name(id, 0, i)]);
          value = group[name(id, 1, i)];
        }
        args[args.length] = importAddress(id, i, value, hidden !== undefined);
      }
      run(args);
      const instance = bridge(LAST_INSTANCE);
      const exports = create(null);
      const length = bridge(EXPORT_COUNT, id);
      for (let i = 0; i < length; i++) {
        const kind = bridge(EXPORT_KIND, id, i);
        exports[name(id, 2, i)] = wrap(kind, bridge(EXPORT_ADDRESS, instance, i));
      }
      record(this, INSTANCE, instance).exports = freeze(exports);
    }
    get exports() { return slot(this, INSTANCE).exports; }
  }

  const api = {
    get JSTag() { return jsTag; },
    validate(bytes, compileOptions = undefined) {
      const flags = options(compileOptions);
      if (flags.duplicate || (!flags.strings && flags.namespace === null)) {
        return check(bridge(VALIDATE, bytes)) === 1 && !flags.duplicate;
      }
      const id = bridge(PARSE, bytes);
      return id !== -1 && builtins(check(id), flags) !== null;
    },
    async compile(bytes, compileOptions = undefined) { return new Module(bytes, compileOptions); },
    async instantiate(source, imports = undefined, compileOptions = undefined) {
      const r = getSlot(source);
      if (r && r.kind === MODULE) return new Instance(source, imports);
      const module = new Module(source, compileOptions);
      // Copy source bytes now, but do not touch imports until the next job.
      await 0;
      return {module, instance: new Instance(module, imports)};
    }
  };

  function externId(value) {
    // Map uses SameValueZero. Preserve the sign of JS -0 across the boundary.
    const key = is(value, -0) ? minusZero : value;
    let id = getExtern(key);
    if (id === undefined) {
      id = externValues.length;
      externValues[id] = value;
      setExtern(key, id);
    }
    return id;
  }
  function exposed(type) {
    const base = type & 127;
    if (base === V128 || base === EXN || base === NOEXN) {
      throw new TypeError("Value type is unavailable in JavaScript");
    }
    return base;
  }
  function defaultValue(type) {
    if (type & NON_NULL) throw new TypeError("Missing non-null reference");
    const base = exposed(type);
    if (base === I64) return 0n;
    if (base >= F64) return 0;
    return base === EXTERN ? undefined : null;
  }
  function encode(args, type, value) {
    let tag = exposed(type), lo = 0, hi = 0;
    if (tag === I32) lo = (+value) | 0;
    else if (tag === I64) {
      const signed = asIntN(64, value);
      lo = Number(signed & 0xffffffffn);
      hi = Number((signed >> 32n) & 0xffffffffn);
    } else if (tag === F32) lo = fround(+value);
    else if (tag === F64) lo = +value;
    else if (value === null && !(type & NON_NULL)) tag = NULL;
    else {
      const r = getSlot(value);
      if (value === null) throw new TypeError("Expected non-null reference");
      if (tag === FUNCREF && r && r.kind === FUNC) lo = r.id;
      else if ((tag === ANY || tag === EQ || tag === I31 || tag === EXTERN) &&
               typeof value === "number" && is(value, (value << 1) >> 1)) {
        hi = tag === EXTERN ? 1 : 0;
        tag = I31;
        lo = value & 0x7fffffff;
      } else if (r && (r.kind === STRUCT || r.kind === ARRAY) &&
                 (tag === ANY || tag === EQ || tag === EXTERN || tag === r.kind)) {
        hi = tag === EXTERN ? 1 : 0;
        tag = r.kind;
        lo = r.id;
      } else if (tag === ANY || tag === EXTERN) lo = externId(value);
      else throw new TypeError("Incompatible WebAssembly reference");
    }
    args[args.length] = tag;
    args[args.length] = lo;
    args[args.length] = hi;
  }
  function read(i) {
    const tag = exposed(bridge(SLOT, i, 0)), lo = bridge(SLOT, i, 1);
    if (tag === I64) return (BigInt(bridge(SLOT, i, 2) | 0) << 32n) | BigInt(lo);
    if (tag >= F64) return lo;
    if (tag === NULL) return null;
    if (tag === I31) return (lo << 1) >> 1;
    if (tag === EXTERN || tag === ANY) return externValues[lo];
    return wrap(tag === FUNCREF ? FUNC : tag, lo);
  }
  function values(count) {
    const result = list();
    for (let i = 0; i < count; i++) result[i] = read(i);
    return result;
  }
  function sequence(types, input, args) {
    const items = list();
    for (const value of input) items[items.length] = value;
    if (items.length !== types.length) throw new TypeError("Wrong number of values");
    for (let i = 0; i < types.length; i++) encode(args, types[i], items[i]);
  }
  function checkSignature(params, results) {
    for (let i = 0; i < params.length; i++) exposed(params[i]);
    for (let i = 0; i < results.length; i++) exposed(results[i]);
  }
  function callback(entry) {
    const types = entry.results;
    checkSignature(entry.params, types);
    // Copy all arguments before entering guest code, which may reenter Wasm.
    const result = apply(entry.fn, undefined, values(entry.params.length));
    const args = list(RESUME);
    if (types.length === 1) encode(args, types[0], result);
    else if (types.length > 1) sequence(types, result, args);
    return args;
  }
  function run(args) {
    while (true) {
      syncMemories(true);
      const status = apply(bridge, undefined, args);
      syncMemories(false);
      if (status === -7) {
        // Only an exposed shared buffer can have local waitAsync registrations.
        const memory = cached[MEMORY + ":" + bridge(SLOT, 0, 0)];
        const buffer = memory && getSlot(memory).buffer;
        let count = 0;
        if (buffer) {
          const view = new Int32Array(buffer, bridge(SLOT, 0, 1), 1);
          count = notify(view, 0, bridge(SLOT, 0, 2));
        }
        args = list(RESUME);
        encode(args, I32, count);
        continue;
      }
      if (status <= 0) return check(status);
      try {
        args = callback(callbacks[status]);
      } catch (error) {
        const r = getSlot(error);
        if (callbacks[status].builtin) args = list(THROW, -1);
        else if (r && r.kind === EXCEPTION) args = list(THROW, r.id);
        else {
          const payload = list(EXN_NEW, slot(jsTag, TAG).id);
          encode(payload, EXTERN, error);
          args = list(THROW, check(apply(bridge, undefined, payload)));
        }
      }
    }
  }
  function exportedFunction(id) {
    const params = signature(SIGNATURE, FUNC, id, 0);
    const results = signature(SIGNATURE, FUNC, id, 1);
    // Zero-argument calls can share their immutable request even on reentry.
    // Numeric results have a known slot representation.
    const simple = params.length === 0 && results.length === 1 &&
                   (results[0] === I32 || results[0] === F32 || results[0] === F64);
    const request = simple ? list(CALL, id) : null;
    const fn = simple ? () => {
      run(request);
      return bridge(SLOT, 0, 1);
    } : (...input) => {
      checkSignature(params, results);
      const args = list(CALL, id);
      for (let i = 0; i < params.length; i++) {
        encode(args, params[i], i < input.length ? input[i] : undefined);
      }
      run(args);
      if (results.length === 1) return read(0);
      if (results.length > 1) return setPrototypeOf(values(results.length), arrayPrototype);
    };
    property(fn, "name", "" + bridge(FUNCTION_INDEX, id), false);
    property(fn, "length", params.length, false);
    return fn;
  }

  // Aliased exports, imported objects, and e.g. table.get must return the same wrapper.
  function bind(object, kind, id) {
    cached[kind + ":" + id] = object;
    const r = record(object, kind, id);
    if (kind === GLOBAL) r.type = bridge(GLOBAL_TYPE, id);
    if (kind === TABLE) r.type = bridge(TABLE_TYPE, id);
    if (kind === MEMORY) {
      const flags = bridge(MEMORY_FLAGS, id);
      r.wide = (flags & 4) !== 0;
      r.shared = (flags & 2) !== 0;
    }
    if (kind === TAG) r.params = signature(SIGNATURE, TAG, id, 0);
    return r;
  }
  function opaque() { throw new TypeError("Opaque WebAssembly object"); }
  function wrap(kind, id) {
    let object = cached[kind + ":" + id];
    if (object === undefined) {
      if (kind === FUNC) object = exportedFunction(id);
      else if (kind === ARRAY || kind === STRUCT) {
        object = new Proxy(freeze(create(null)), {
          __proto__: null, set: opaque, deleteProperty: opaque, preventExtensions: opaque
        });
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
    while (n >= 128n) {
      bytes[bytes.length] = Number(n & 127n) | 128;
      n >>= 7n;
    }
    bytes[bytes.length] = Number(n);
  }
  function append(bytes, other) {
    for (let i = 0; i < other.length; i++) bytes[bytes.length] = other[i];
  }
  function definition(kind, key, body) {
    const label = kind + ":" + key;
    if (modules[label] !== undefined) return modules[label];
    const bytes = list(0, 97, 115, 109, 1, 0, 0, 0);
    bytes[8] = kind === TAG ? 1 : kind === TABLE ? 4 : kind === MEMORY ? 5 : 6;
    unsigned(bytes, body.length);
    append(bytes, body);
    if (kind === TAG) append(bytes, [13, 3, 1, 0, 0]);
    append(bytes, [7, 4, 1, 0, kind, 0]);
    const id = check(bridge(PARSE, new Uint8Array(bytes)));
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
    if (type === undefined) throw new TypeError("Unknown WebAssembly value type");
    return type;
  }
  function newGlobal(type, mutable, value) {
    const args = list(GLOBAL_NEW, 0);
    encode(args, type, value);
    const body = list(1);
    if (type & NON_NULL) body[body.length] = 100;
    append(body, [type & 127, mutable ? 1 : 0]);
    if (type & NON_NULL) {
      const base = type & 127;
      if (base !== ANY && base !== EQ && base !== I31 && base !== EXTERN) {
        throw new LinkError("Non-defaultable reference requires a WebAssembly.Global");
      }
      // Use ref.i31 (i32.const 0) as the non-null template initializer.
      append(body, [65, 0, 251, 28]);
      if (base === EXTERN) append(body, [251, 27]); // extern.convert_any
    } else if (type >= F64) {
      body[body.length] = 65 + I32 - type;
      const size = type === F32 ? 4 : type === F64 ? 8 : 1;
      for (let i = 0; i < size; i++) body[body.length] = 0;
    } else append(body, [208, type]);
    body[body.length] = 11;
    args[1] = definition(GLOBAL, type + ":" + mutable, body);
    return check(apply(bridge, undefined, args));
  }
  function globalValue(receiver) {
    const r = slot(receiver, GLOBAL);
    exposed(r.type);
    check(bridge(GLOBAL_GET, r.id));
    return read(0);
  }
  class Global {
    constructor(descriptor, value = undefined) {
      const mutable = !!object(descriptor).mutable;
      const type = valueType(descriptor.value);
      if (value === undefined) value = defaultValue(type);
      bind(this, GLOBAL, newGlobal(type, mutable, value));
    }
    get value() { return globalValue(this); }
    set value(value) {
      const r = slot(this, GLOBAL);
      if (!(r.type & MUTABLE)) throw new TypeError("Immutable WebAssembly global");
      const args = list(GLOBAL_SET, r.id);
      encode(args, r.type, value);
      check(apply(bridge, undefined, args));
    }
    valueOf() { return globalValue(this); }
  }

  function primitive(value) {
    return value === null || (typeof value !== "object" && typeof value !== "function");
  }
  // Web IDL's ToBigInt rejects Numbers, unlike the BigInt function, and
  // does not truncate before the unsigned range check.
  function wideIndex(value) {
    if (!primitive(value)) {
      const method = value[toPrimitive];
      if (method !== undefined && method !== null) value = apply(method, value, ["number"]);
      else {
        const obj = value, fn = obj.valueOf;
        if (typeof fn === "function") value = apply(fn, obj, []);
        if (!primitive(value)) value = apply(obj.toString, obj, []);
      }
    }
    if (!primitive(value) || typeof value === "number") throw new TypeError("Expected bigint");
    const integer = BigInt(value);
    if (integer < 0n || integer > 0xffffffffffffffffn) throw new TypeError("Invalid index");
    return integer;
  }
  function index(value, wide) {
    if (wide) return wideIndex(value);
    const n = trunc(+value);
    if (!(n >= 0 && n <= 0xffffffff)) throw new TypeError("Invalid index");
    return n;
  }
  function bounds(descriptor, kind, element) {
    let shared = false;
    const address = descriptor.address;
    const type = address === undefined ? "i32" : `${address}`;
    if (type !== "i32" && type !== "i64") throw new TypeError("Invalid address type");
    const wide = type === "i64";
    const min = index(descriptor.initial, wide);
    const maximum = descriptor.maximum;
    const max = maximum === undefined ? undefined : index(maximum, wide);
    if (max !== undefined && min > max) throw new RangeError("Initial exceeds maximum");
    if (kind === MEMORY) {
      const limit = wide ? 0x1fffffffff : 65536;
      if (min > limit || max > limit) throw new RangeError("Invalid memory size");
      shared = !!descriptor.shared;
      if (shared && max === undefined) throw new TypeError("Shared memory needs a maximum");
    }
    if (min > (kind === TABLE ? 10000000 : 262144)) throw new RangeError("Size exceeds JS limit");
    const body = kind === TABLE ? list(1, element) : list(1);
    const flags = (wide ? 4 : 0) | (shared ? 2 : 0) | (max === undefined ? 0 : 1);
    body[body.length] = flags;
    unsigned(body, min);
    if (max !== undefined) unsigned(body, max);
    return definition(kind, element + ":" + flags + ":" + min + ":" + max, body);
  }
  function tableWrite(op, r, x, value) {
    const n = index(x, r.type & WIDE);
    const args = list(op, r.id, Number(n));
    encode(args, r.type, value === undefined ? defaultValue(r.type) : value);
    const max = op === TABLE_GROW ? 10000000 - bridge(TABLE_LENGTH, r.id) : 10000000;
    if (n > max) throw new RangeError("Table bounds exceeded");
    return check(apply(bridge, undefined, args));
  }
  class Table {
    constructor(descriptor, value = undefined) {
      const type = valueType(object(descriptor).element);
      if (type !== FUNCREF && type !== EXTERN) throw new TypeError("Invalid element type");
      const module = bounds(descriptor, TABLE, type);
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
      bind(this, TABLE, id);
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
      if (n >= bridge(TABLE_LENGTH, r.id)) throw new RangeError("Table bounds exceeded");
      check(bridge(TABLE_GET, r.id, Number(n)));
      return read(0);
    }
    set(x, value = undefined) {
      tableWrite(TABLE_SET, slot(this, TABLE), x, value);
    }
  }

  // Separate heaps are observable only at language transitions. Refresh
  // exposed buffers at every transition, including traps and JS callbacks.
  function refresh(r) {
    const generation = bridge(MEMORY_GENERATION, r.id);
    if (generation !== r.generation) {
      const size = bridge(MEMORY_PAGES, r.id) * 65536;
      const buffer = r.shared ? freeze(new SharedArrayBuffer(size)) : new ArrayBuffer(size);
      if (r.shared) bridge(ALIAS_SHARED, r.buffer, buffer);
      else if (r.buffer) bridge(DETACH, r.buffer);
      r.buffer = buffer;
      r.generation = generation;
    }
    check(bridge(MEMORY_OUT, r.id, r.buffer));
  }
  function syncMemories(input) {
    for (let i = 0; i < memories.length; i++) {
      const r = memories[i];
      if (input) check(bridge(MEMORY_IN, r.id, r.buffer));
      else refresh(r);
    }
  }
  class Memory {
    constructor(descriptor) {
      bind(this, MEMORY, allocate(bounds(object(descriptor), MEMORY, 0)));
    }
    get buffer() {
      const r = slot(this, MEMORY);
      if (!r.buffer) {
        refresh(r);
        memories[memories.length] = r;
      }
      return r.buffer;
    }
    grow(delta) {
      const r = slot(this, MEMORY);
      const amount = Number(index(delta, r.wide));
      if (amount > 262144 - bridge(MEMORY_PAGES, r.id)) throw new RangeError("Invalid memory size");
      if (r.buffer) check(bridge(MEMORY_IN, r.id, r.buffer));
      const previous = check(bridge(MEMORY_GROW, r.id, amount));
      if (r.buffer) refresh(r);
      return r.wide ? BigInt(previous) : previous;
    }
  }

  class Tag {
    constructor(descriptor) {
      const params = list();
      let key = "";
      for (const value of object(object(descriptor).parameters)) {
        const type = valueType(value);
        params[params.length] = type;
        key += ":" + type;
      }
      const body = list(1, 96);
      unsigned(body, params.length);
      append(body, params);
      body[body.length] = 0;
      bind(this, TAG, allocate(definition(TAG, key, body)));
    }
  }
  function exception(id) {
    const tag = bridge(EXN_TAG, id);
    if (tag === slot(jsTag, TAG).id) {
      check(bridge(EXN_READ, id));
      return read(0);
    }
    return wrap(EXCEPTION, id);
  }
  class Exception {
    constructor(tag, payload, options = undefined) {
      const r = slot(tag, TAG);
      if (tag === jsTag) throw new TypeError("Reserved tag");
      const args = list(EXN_NEW, r.id);
      sequence(r.params, object(payload), args);
      if (options !== undefined && options !== null) object(options).traceStack;
      bind(this, EXCEPTION, check(apply(bridge, undefined, args)));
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
      if (bridge(EXN_TAG, id) !== r.id) throw new TypeError("Wrong tag");
      if (n >= r.params.length) throw new RangeError("Exception index out of bounds");
      exposed(r.params[n]);
      check(bridge(EXN_READ, id));
      return read(n);
    }
  }

  const prototypes = [null, Table.prototype, Memory.prototype, Global.prototype,
                      Tag.prototype, Module.prototype, Instance.prototype, Exception.prototype];
  const jsTag = new Tag({parameters: ["externref"]});
  property(api, Symbol.toStringTag, "WebAssembly", false);
  for (const ctor of [CompileError, LinkError, RuntimeError]) {
    property(api, ctor.name, ctor, true);
  }
  for (const ctor of [Module, Instance, Global, Table, Memory, Tag, Exception]) {
    property(api, ctor.name, ctor, true);
    property(ctor.prototype, Symbol.toStringTag, "WebAssembly." + ctor.name, false);
    for (const key of Object.getOwnPropertyNames(ctor.prototype)) {
      if (key !== "constructor") defineProperty(ctor.prototype, key, {enumerable: true});
    }
  }
  for (const key of ["imports", "exports", "customSections"]) {
    defineProperty(Module, key, {enumerable: true});
  }
  property(globalThis, "WebAssembly", api, true);
})();
