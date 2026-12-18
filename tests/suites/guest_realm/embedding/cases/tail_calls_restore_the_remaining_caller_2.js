g.forward = Reflect.apply;
g.local = new Proxy(local.bind(null), {});
foreign = g.Function(
  "n",
  "\"use strict\"; if (!n) throw new TypeError(); return forward(local,null,[n-1])",
);
let result;
try {
  local(71);
} catch (e) {
  result = Object.getPrototypeOf(e) === g.TypeError.prototype;
}
result && local(70) === globalThis
  && Object.getPrototypeOf([]) === Array.prototype;
