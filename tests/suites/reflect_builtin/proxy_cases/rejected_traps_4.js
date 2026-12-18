Reflect.preventExtensions(new Proxy(
  {},
  {
    preventExtensions() {
      return 1;
    },
  },
));
