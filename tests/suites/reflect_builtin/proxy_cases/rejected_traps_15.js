Reflect.ownKeys(new Proxy(
  {},
  {
    ownKeys() {
      return ["x", "x"];
    },
  },
));
