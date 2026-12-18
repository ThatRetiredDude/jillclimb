let m = new WeakMap();
let s = new WeakSet();
let k = Symbol("a");
let o = {};
let threw = false;
m.set(k, o);
s.add(o);
try {
  s.add(Symbol.for("b"));
} catch (e) {
  threw = true;
}
threw && s.has(m.get(k));
