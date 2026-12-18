let log = "",
  handler = new Proxy(
    {},
    {
      get(t, k) {
        log += k;
        return function() {
          return 7;
        };
      },
    },
  );
Reflect.get(new Proxy({}, handler), "x") === 7 && log === "get";
