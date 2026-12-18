let a = Symbol("x"), b = Symbol("x"), next = a, log = "";
let key = {
  [Symbol.toPrimitive](hint) {
    log += hint;
    return next;
  },
};
class Pair {
  [a] = 2;
  [b] = 3;
}
let target = new Pair();
let p = new Proxy(target, {
  get(t, k) {
    log += k === a ? "g" : "?";
    return t[k];
  },
  set(t, k, v) {
    log += k === a ? "s" : "?";
    t[k] = v;
    return true;
  },
  ownKeys() {
    return [b, a];
  },
});
function* edit() {
  return p[key] += yield 1;
}
let it = edit();
it.next().value === 1 && log === "stringg";
