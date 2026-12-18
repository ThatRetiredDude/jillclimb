let base = {}, calls = 0;
function make(proto, len) {
  const pair = Proxy.revocable(function() {}, {});
  const target = pair.proxy.bind(null);
  Object.defineProperty(target, "prototype", {
    get() {
      if (this !== target) throw 1;
      calls++;
      pair.revoke();
      return proto;
    },
  });
  return Reflect.construct(Array, [len], target);
}
let a = make(base, -0), type = false, range = false;
try {
  make(17, -1);
} catch (e) {
  type = e instanceof TypeError;
}
try {
  make(base, -1);
} catch (e) {
  range = e instanceof RangeError;
}
type && range && calls === 3 && a.length === 0
  && Object.getPrototypeOf(a) === base;
