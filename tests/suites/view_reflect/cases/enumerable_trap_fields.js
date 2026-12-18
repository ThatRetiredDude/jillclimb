const a = new Uint8Array([1, 2]);
const seen = [];
const p = new Proxy(a, {
  getOwnPropertyDescriptor(t, k) {
    seen.push(k);
    return {
      configurable: true,
      enumerable: k === "0",
      get value() {
        seen.push("value");
        return -1;
      },
    };
  },
});
Object.keys(new Proxy(p, {})).join() === "0"
  && seen.join() === "0,value,1,value";
