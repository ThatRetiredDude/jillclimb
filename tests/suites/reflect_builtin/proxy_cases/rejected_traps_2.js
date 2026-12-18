let t = {};
Reflect.preventExtensions(t);
Reflect.setPrototypeOf(
  new Proxy(t, {
    setPrototypeOf() {
      return true;
    },
  }),
  null,
);
