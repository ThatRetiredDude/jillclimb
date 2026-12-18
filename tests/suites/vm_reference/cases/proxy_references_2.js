var trace = 0,
  p = new Proxy(
    {},
    {
      get(t, k, r) {
        if (r === 5 && k === "17") {
          trace = 1;
          return 4;
        }
      },
      set(t, k, v, r) {
        if (r === 5 && k === "17" && v === 7) {
          trace = trace * 10 + 2;
        }
        return true;
      },
      deleteProperty() {
        throw 3;
      },
    },
  );
Object.setPrototypeOf(Number.prototype, p);
var n = 5;
(n[17] += 3) === 7 && delete n[17] && trace === 12;
