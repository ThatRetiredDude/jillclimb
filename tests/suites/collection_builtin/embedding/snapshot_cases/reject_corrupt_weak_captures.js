let k = {}, s = Symbol(), bad = Symbol.for("registered");
let w = new WeakRef(k), v = new WeakRef(s), f = () => {};
let r = new FinalizationRegistry(f), held = 100n;
r.register(k, w, s);
r.register(s, held);
r.register(k, 5, s);
r.unregister(s);
let later = () => {};
