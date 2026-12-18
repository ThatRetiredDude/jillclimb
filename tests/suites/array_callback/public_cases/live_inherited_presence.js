let trace = "";
const proto = new Proxy(
  {},
  {
    has(t, k) {
      trace += "h" + k;
      if (k === "0") Object.defineProperty(root, k, { value: 5 });
      return k !== "1";
    },
    get(t, k, r) {
      if (r !== root || k !== "2") throw 1;
      trace += "g" + k;
      return undefined;
    },
  },
);
const root = Object.create(proto);
Object.defineProperty(root, "length", { value: 3 });
Reflect.has = Reflect.get = () => {
  throw 2;
};
const ctx = {};
Array.prototype.forEach.call(root, function(x, i, a) {
  if (this !== ctx || a !== root || x !== (i === 0 ? 5 : undefined)) throw 3;
  trace += "m" + i;
}, ctx);
trace === "h0m0h1h2g2m2";
