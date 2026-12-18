let log = "", expected, sentinel = {};
let base = new Proxy(function() {}, {
  get(target, key, receiver) {
    if (key === "prototype") {
      if (receiver !== base) throw 1;
      log += "p";
      if (expected) throw sentinel;
      expected = target.prototype;
    }
    return Reflect.get(target, key, receiver);
  },
});
class Child extends base {}
if (Object.getPrototypeOf(Child.prototype) !== expected) throw 2;
try {
  class Other extends base {}
  throw 3;
} catch (e) {
  if (e !== sentinel) throw e;
  log += "x";
}
function tag(parts) {
  log += "t";
  return parts[0];
}
function sum(key, left, right, text, re) {
  log += "s";
  if (arguments.length !== 5 || !re.test(key + text)) throw 4;
  return Number(left + right);
}
function* invoke() {
  for (let key in { a: true }) {
    log += key;
    return sum(...[key, 19n], yield 41n, tag`b`, /^ab$/);
  }
}
let g = invoke();
let first = g.next();
if (first.done || first.value !== 41n || log !== "ppxa") throw 5;
let last = g.next(23n);
if (!last.done || log !== "ppxats") throw 6;
last.value;
