Reflect.set(
  new Proxy(
    {},
    {
      set(t, k) {
        Reflect.defineProperty(t, k, { value: 0 });
        return true;
      },
    },
  ),
  "x",
  -0,
);
