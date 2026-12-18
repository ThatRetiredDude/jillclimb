let k = {},
  s = Symbol(),
  old = Symbol(),
  w = new WeakRef(k),
  v = new WeakRef(s);
let a = new FinalizationRegistry(() => {}),
  b = new FinalizationRegistry(() => {});
a.register(k, 10, old);
a.register(s, k, old);
b.register(k, 30, old);
a.unregister(old);
a.register(s, 500n, k);
a.register(k, v, s);
a.register(s, k, s);
a.unregister(s);
a.register(s, 50, s);
a.register(k, s);
