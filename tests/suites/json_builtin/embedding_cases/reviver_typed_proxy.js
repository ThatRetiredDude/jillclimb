const bytes = new Uint8Array([5]);
let trace = "";
const proxy = new Proxy(bytes, {
  defineProperty(t, k, d) {
    trace += k;
    return Reflect.defineProperty(t, k, d);
  },
});
function replace(value) {
  return JSON.parse("{\"a\":1,\"b\":0,\"a\":1e0}", function(k, v, c) {
    if (k === "a") {
      if (c.source !== "1e0") throw 1;
      this.b = proxy;
    }
    return this === proxy ? value : v;
  });
}
try {
  replace(Symbol());
  throw 2;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
bytes[0] === 5 && replace(257).b === proxy && bytes[0] === 1 && trace === "00";
