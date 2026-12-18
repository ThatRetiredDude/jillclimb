let m = new Map(), start = m.keys(), n = new Map(), w = new WeakMap();
let local = Symbol("local"), reg = Symbol.for("r");
w.set(local, m);
m.set(4, 500n);
let it = m.keys();
it.next();
reg;
