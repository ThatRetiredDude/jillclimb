const map = new Map(), weak = new WeakMap();
const key = {};
map.set(-0, 11);
weak.set(key, 12);
function reason(action) {
  try {
    action();
  } catch (e) {
    if (e instanceof TypeError) return e.message;
    throw e;
  }
  throw 1;
}
const bad = new Proxy(
  {},
  {
    get() {
      throw 2;
    },
  },
);
const rejected = WeakMap.prototype.getOrInsertComputed;
let ok = reason(() => rejected.call(map, 0, bad))
  === "expected a WeakMap receiver";
ok = ok && reason(() => weak.getOrInsertComputed(Symbol.for("x"), bad))
    === "weak collections require an object or an unregistered symbol";
ok = ok && reason(() => weak.getOrInsertComputed(key, bad))
    === "WeakMap.prototype.getOrInsertComputed: callback must be a function";
ok = ok && reason(() => map.getOrInsertComputed(0, bad))
    === "Map.prototype.getOrInsertComputed: callback must be a function";
const callable = Proxy.revocable(() => 3, {});
callable.revoke();
ok = ok && map.getOrInsertComputed(0, callable.proxy) === 11
  && weak.getOrInsertComputed(key, callable.proxy) === 12;
reason(() => map.getOrInsertComputed(key, callable.proxy));
try {
  weak.getOrInsertComputed(map, () => {
    throw key;
  });
  ok = false;
} catch (e) {
  ok = ok && e === key;
}
ok && map.size === 1 && !weak.has(map);
