let log = "", w, ok = 0;
const result = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== result) throw 9;
      log += k;
      return k === "done" ? true : 17;
    },
  },
);
const i = new Proxy(
  {},
  {
    get(t, k, r) {
      if (r !== i) throw 8;
      log += k;
      if (k === "throw") throw 7;
      return function(n) {
        if (this !== i || n !== 3 || arguments.length !== 1) throw 6;
        return result;
      };
    },
  },
);
Reflect.get = null;
