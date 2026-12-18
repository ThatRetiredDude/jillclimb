let trace = "";
const proxy = new Proxy(
  { d: 1, w: 2 },
  {
    deleteProperty(t, k) {
      trace += "D" + k;
      return false;
    },
    defineProperty(t, k, p) {
      if (!p.configurable || !p.writable || !p.enumerable) throw 1;
      trace += "W" + k + p.value;
      return false;
    },
  },
);
Reflect.deleteProperty = Reflect.defineProperty = function() {
  throw 2;
};
const result = JSON.parse(
  "{\"a\":0,\"b\":{\"d\":1,\"w\":2}}",
  function(k, v, c) {
    if (k === "a") this.b = proxy;
    if (this === proxy) {
      if (c.source !== undefined) throw 3;
      if (k === "d") return undefined;
      return 7;
    }
    return v;
  },
);
trace === "DdWw7" && result.b === proxy && result.b.d === 1 && result.b.w === 2;
