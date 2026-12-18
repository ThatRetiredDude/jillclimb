Reflect.deleteProperty(
  new Proxy(
    {},
    {
      deleteProperty(t, k) {
        Reflect.defineProperty(t, k, {});
        return true;
      },
    },
  ),
  "x",
);
