const F = create(),
  local = TypeError.prototype,
  foreign = F.TypeError.prototype;
const sentinel = {};
let reads = 0;
function poison() {
  ++reads;
  throw sentinel;
}
Object.defineProperty(globalThis, "TypeError", { get: poison });
Object.defineProperty(F, "TypeError", { get: poison });
const subject = new Proxy(new String("private"), { get: poison });
function rejects(action, proto, message) {
  try {
    action();
  } catch (e) {
    const own = Object.getOwnPropertyDescriptor(e, "message");
    if (
      Object.getPrototypeOf(e) !== proto || !own || own.enumerable
      || !own.writable || !own.configurable || own.value !== message
    ) throw 1;
    return;
  }
  throw 2;
}
for (const C of [RegExp, F.RegExp]) {
  const proto = C === RegExp ? local : foreign;
  const search = C.prototype[Symbol.search], all = C.prototype[Symbol.matchAll];
  rejects(() => C.escape(subject), proto, "RegExp.escape: expected a string");
  if (C.escape.call(subject, "a") !== "\\x61") throw 3;
  for (const receiver of [null, undefined, false, 0, "", 1n, Symbol()]) {
    rejects(
      () => search.call(receiver, subject),
      proto,
      "RegExp search: receiver must be an object",
    );
    rejects(
      () => all.call(receiver, subject),
      proto,
      "RegExp matchAll: receiver must be an object",
    );
  }
}
if (reads !== 0) throw 4;
const generic = {
  lastIndex: -0,
  exec() {
    return { index: 17 };
  },
};
const search = F.RegExp.prototype[Symbol.search];
try {
  search.call(generic, subject);
  throw 5;
} catch (e) {
  if (e !== sentinel) throw 6;
}
reads === 1 && search.call(generic, "x") === 17
  && Object.is(generic.lastIndex, -0);
