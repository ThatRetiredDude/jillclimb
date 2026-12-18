let log = "",
  t = new Proxy(
    { a: 1 },
    {
      isExtensible() {
        log += "e";
        return true;
      },
      ownKeys() {
        log += "k";
        return ["a"];
      },
      getOwnPropertyDescriptor() {
        log += "d";
        return { configurable: true };
      },
    },
  );
let p = new Proxy(t, {
  ownKeys() {
    log += "t";
    return ["x"];
  },
});
Reflect.ownKeys(p)[0] === "x" && log === "tekd";
