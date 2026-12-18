let log = "",
  inner = new Proxy(
    {},
    {
      getOwnPropertyDescriptor() {
        log += "d";
      },
      isExtensible() {
        log += "e";
        return true;
      },
    },
  );
let outer = new Proxy(inner, {
  getOwnPropertyDescriptor() {
    log += "t";
    return {
      configurable: true,
      get value() {
        log += "v";
        return 1;
      },
    };
  },
});
Reflect.getOwnPropertyDescriptor(outer, "x").value === 1 && log === "tdev";
