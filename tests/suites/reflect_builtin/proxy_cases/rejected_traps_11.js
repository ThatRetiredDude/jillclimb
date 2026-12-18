Reflect.defineProperty(
  new Proxy([], {
    defineProperty() {
      return true;
    },
  }),
  "length",
  { writable: false },
);
