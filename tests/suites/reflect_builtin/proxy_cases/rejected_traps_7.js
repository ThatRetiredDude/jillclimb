let t = { x: 2 };
Reflect.preventExtensions(t);
Reflect.has(
  new Proxy(t, {
    has() {
      return 0;
    },
  }),
  "x",
);
