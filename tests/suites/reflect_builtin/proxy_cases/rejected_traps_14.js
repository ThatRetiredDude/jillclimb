Reflect.ownKeys(new Proxy(
  {},
  {
    ownKeys() {
      return [1];
    },
  },
));
