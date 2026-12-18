Reflect.isExtensible(new Proxy(
  {},
  {
    isExtensible() {
      return false;
    },
  },
));
