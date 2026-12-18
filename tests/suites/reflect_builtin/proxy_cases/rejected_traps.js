Reflect.getPrototypeOf(new Proxy(
  {},
  {
    getPrototypeOf() {
      return 1;
    },
  },
));
