Reflect.getOwnPropertyDescriptor(
  new Proxy(
    {},
    {
      getOwnPropertyDescriptor() {
        return {};
      },
    },
  ),
  "x",
);
