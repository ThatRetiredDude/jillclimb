let log = "",
  t = {},
  d = new Proxy(
    {},
    {
      has(t, k) {
        log += k + " ";
        return k === "value";
      },
      get(t, k) {
        log += "read ";
        return 42;
      },
    },
  );
Reflect.defineProperty(t, "x", d) && t.x === 42
  && log === "enumerable configurable value read writable get set ";
