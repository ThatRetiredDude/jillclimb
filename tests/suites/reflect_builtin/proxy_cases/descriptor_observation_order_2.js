let inner = new Proxy(
  {},
  {
    isExtensible() {
      throw 3;
    },
  },
);
let outer = new Proxy(inner, { getOwnPropertyDescriptor() {} });
Reflect.getOwnPropertyDescriptor(outer, "x") === undefined;
