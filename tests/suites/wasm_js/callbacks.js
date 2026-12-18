const foreign = child();
const foreignError = foreign.TypeError.prototype;
const fn = foreign.eval("() => globalThis.answer");
const num = new foreign.Proxy(fn.bind(null), {
  apply(_, receiver, args) {
    foreign.args = args;
    return foreign.answer;
  },
});
const poison = () => {
  throw "poisoned";
};
foreign.TypeError = foreign.Reflect.apply = foreign.BigInt.asIntN = poison;
foreign.Object = foreign.Reflect.get = foreign.Math.max = poison;
const e = new WebAssembly.Instance(mod, {
  app: {
    num,
    big: fn,
    pair: fn,
    ref: fn,
    simd: fn,
  },
}).exports;
function bad(call, answer) {
  foreign.answer = answer;
  try {
    call();
  } catch (error) {
    return Object.getPrototypeOf(error) !== foreignError;
  }
  return true;
}
let failures = 0;
if (bad(e.number, Symbol())) failures |= 1;
if (
  Object.getPrototypeOf(foreign.args) !== foreign.Array.prototype
  || foreign.args[0] !== 42
) failures |= 2;
if (bad(e.big, 0)) failures |= 4;
if (bad(e.pair, 0)) failures |= 8;
if (bad(e.pair, [])) failures |= 16;
if (bad(e.pair, [1, Symbol()])) failures |= 32;
if (bad(e.ref, {})) failures |= 64;
if (bad(e.simd, 1)) failures |= 128;

// A conversion that throws guest code's own exception must preserve identity.
const original = new TypeError();
foreign.answer = {
  valueOf() {
    throw original;
  },
};
try {
  e.number();
  failures |= 256;
} catch (error) {
  if (error !== original) failures |= 512;
}
foreign.answer = "3.25";
if (
  e.number() !== 3.25 || "__willclimb" in foreign || "WebAssembly" in foreign
) {
  failures |= 1024;
}
if (bad(e.ref, e.number)) failures |= 2048;
if (bad(e.number, 1n)) failures |= 4096;
foreign.answer = -0;
if (!Object.is(e.number(), -0)) failures |= 8192;

// Boxing a primitive result to find its iterator also uses this realm.
foreign.String.prototype[Symbol.iterator] = function() {
  "use strict";
  if (this !== "x") throw new Error("unexpected iterator receiver");
  return [1, 2].values();
};
foreign.answer = "x";
e.pair();
foreign.answer = 42n;
e.big();
foreign.answer = null;
e.ref();

// Importing a callable proxy does not inspect its target or require it to
// remain live. Its invocation throws in the proxy's associated realm.
const revoked = foreign.Proxy.revocable(fn, {});
revoked.revoke();
const r = new WebAssembly.Instance(mod, {
  app: {
    num: revoked.proxy,
    big: fn,
    pair: fn,
    ref: fn,
    simd: fn,
  },
}).exports;
if (bad(r.number, 1)) failures |= 16384;

// Finish iteration before conversion. A nested entry can reuse the native
// argument buffer without replacing earlier results or replaying valueOf.
let trace = "";
foreign.answer = (function*() {
  yield {
    valueOf() {
      trace += "a";
      return 7;
    },
  };
  yield {
    valueOf() {
      trace += "b";
      foreign.answer = 9;
      return e.number();
    },
  };
  trace += "i";
})();
const pair = e.pair();
if (trace !== "iab" || pair[0] !== 7 || pair[1] !== 9) failures |= 32768;
failures;
