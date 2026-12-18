Reflect.get(
  new Proxy(
    {},
    {
      get(t, k) {
        Reflect.defineProperty(t, k, { value: 1 });
        return 2;
      },
    },
  ),
  "x",
);
