let log = "", own = 10;
Object.setPrototypeOf(
  globalThis,
  new Proxy(
    {},
    {
      has(t, key) {
        return key === "viaProxy" || key === "own";
      },
      get(t, key, receiver) {
        if (key !== "viaProxy" || receiver !== globalThis) throw 0;
        log += "g";
        return 5;
      },
      set(t, key, value, receiver) {
        if (receiver !== globalThis) throw 0;
        log += key + value;
        return true;
      },
    },
  ),
);
viaProxy += 2;
missing = 3;
own === 10 && typeof unknown === "undefined" && log === "gviaProxy7missing3";
