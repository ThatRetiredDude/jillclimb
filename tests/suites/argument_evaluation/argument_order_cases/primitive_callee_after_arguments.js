const type = TypeError, token = {};
globalThis.TypeError = function() {
  throw token;
};
let order = "", last;
const object = {
  get f() {
    order += "g";
    return "secret";
  },
};
function arg() {
  order += "a";
}
function error(fn) {
  try {
    fn();
    return false;
  } catch (e) {
    const d = Object.getOwnPropertyDescriptor(e, "message");
    const ok = Object.getPrototypeOf(e) === type.prototype && e !== last
      && d !== undefined
      && d.value === "expected a function" && d.configurable && d.writable
      && !d.enumerable;
    last = e;
    return ok;
  }
}
let ok = error(() => object.f(arg())) && error(() => object.f(...[arg()]));
for (const v of [null, undefined, false, 5, 1n, Symbol("secret")])
  ok = error(() => v()) && ok;
let skipped = null;
skipped?.(arg());
try {
  object.f((() => {
    order += "t";
    throw token;
  })());
  ok = false;
} catch (e) {
  ok = ok && e === token;
}
ok && order === "gagagt";
