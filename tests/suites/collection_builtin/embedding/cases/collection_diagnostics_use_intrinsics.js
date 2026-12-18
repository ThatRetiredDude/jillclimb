const proto = TypeError.prototype;
function poison() {
  throw 47;
}
Object.defineProperty(globalThis, "TypeError", { get: poison });
Object.defineProperty(proto, "message", { get: poison, set: poison });
const traps = { get: poison, getPrototypeOf: poison };
let previous;
function check(action, expected) {
  try {
    action();
  } catch (e) {
    const own = Object.getOwnPropertyDescriptor(e, "message");
    if (
      e === previous || Object.getPrototypeOf(e) !== proto
      || !own || own.enumerable || !own.configurable || !own.writable
      || own.value !== expected
    ) throw 52;
    previous = e;
    return;
  }
  throw 53;
}
for (const C of [Map, Set, WeakMap, WeakSet]) {
  const fake = new Proxy(new C(), traps);
  const expected = "expected a " + C.name + " receiver";
  check(() => C(fake), "construct " + C.name + " with 'new'");
  check(() => C.prototype.has.call(fake, fake), expected);
  check(() => C.prototype.delete.call(null, fake), expected);
}
const map = new Map(), set = new Set();
const poisonObject = new Proxy({}, traps);
check(
  () => Set.prototype.union.call(map, poisonObject),
  "expected a Set receiver",
);
for (const c of [map, set]) {
  check(
    () => c.forEach(poisonObject),
    c.constructor.name + ".prototype.forEach: callback must be a function",
  );
}
const next = map.keys().next;
for (const invalid of [undefined, poisonObject, set.values()]) {
  check(() => next.call(invalid), "incompatible collection iterator receiver");
}
true;
