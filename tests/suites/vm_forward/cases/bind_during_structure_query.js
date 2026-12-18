let seen = "", inner;
const reason = {}, bind = Function.prototype.bind;
function h(a, b) {
  return a - b;
}
const proxy = new Proxy(x => x + 1, {
  getPrototypeOf() {
    seen += "p";
    return null;
  },
  getOwnPropertyDescriptor(t, k) {
    if (k !== "length") throw reason;
    seen += "d";
    inner = h.bind(null, 9);
  },
  get(t, k, receiver) {
    if (k !== "name" || receiver !== proxy) throw reason;
    seen += "n";
    if (seen.length > 3) throw reason;
    return inner.name;
  },
});
const outer = bind.call(proxy, null, 4);
if (
  outer.name !== "bound bound h" || outer.length !== 0
  || Object.getPrototypeOf(outer) !== null || outer() !== 5
  || inner.length !== 1 || inner(5) !== 4
) throw 1;
let caught;
try {
  bind.call(proxy);
} catch (e) {
  caught = e;
}
seen === "pdnpdn" && caught === reason;
