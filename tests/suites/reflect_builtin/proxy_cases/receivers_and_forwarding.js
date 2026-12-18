let s = Symbol(),
  t = {},
  h = {
    get(a, k, r) {
      return this === h && a === t && k === s && r === 5;
    },
  };
Reflect.get(Object.create(new Proxy(t, h)), s, 5);
