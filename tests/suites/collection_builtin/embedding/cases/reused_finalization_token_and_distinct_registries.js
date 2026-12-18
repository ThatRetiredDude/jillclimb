let o = {},
  s = Symbol(),
  calls = 0,
  f = () => {
    calls++;
  };
let a = new FinalizationRegistry(f), b = new FinalizationRegistry(f);
a.register(o, 0, s);
a.register(s, 1, s);
b.register(o, 2, s);
a.register(o, 3, o);
a.register(o, 4, Symbol.iterator);
a.register(s, 5);
a.register(o, 6, undefined);
a.unregister(s) && !a.unregister(s) && b.unregister(s)
  && !b.unregister(o) && a.unregister(o) && !a.unregister(o)
  && a.register(o, 7, s) === undefined && a.unregister(s)
  && !a.unregister(s) && a.unregister(Symbol.iterator)
  && !a.unregister(Symbol.iterator) && calls === 0;
