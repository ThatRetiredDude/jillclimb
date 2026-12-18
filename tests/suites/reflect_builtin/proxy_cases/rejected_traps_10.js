Reflect.getOwnPropertyDescriptor(
  new Proxy([], {
    getOwnPropertyDescriptor() {
      return { value: 0 };
    },
  }),
  "length",
);
