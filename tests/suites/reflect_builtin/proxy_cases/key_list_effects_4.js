let log = "",
  list = new Proxy(
    {},
    {
      get(t, k) {
        log += k;
        return k === "length" ? 2 : k;
      },
    },
  );
let keys = Reflect.ownKeys(new Proxy(
  {},
  {
    ownKeys() {
      return list;
    },
  },
));
keys.length === 2 && keys[1] === "1" && log === "length01";
