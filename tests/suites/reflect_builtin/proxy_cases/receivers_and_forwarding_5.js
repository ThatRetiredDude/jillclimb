let log = "",
  r = new Proxy(
    {},
    {
      getOwnPropertyDescriptor(t, k) {
        log += "own";
      },
      defineProperty(t, k, d) {
        log += "def";
        return d.value === 17 && d.enumerable && d.writable && d.configurable;
      },
    },
  );
Reflect.set({}, "x", 17, r) && log === "owndef";
