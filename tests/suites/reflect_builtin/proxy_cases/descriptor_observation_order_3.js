let t = {},
  p = new Proxy(t, {
    getOwnPropertyDescriptor() {
      return {
        configurable: true,
        get value() {
          Reflect.preventExtensions(t);
          return 42;
        },
      };
    },
  });
Reflect.getOwnPropertyDescriptor(p, "x").value === 42
  && !Reflect.isExtensible(t);
