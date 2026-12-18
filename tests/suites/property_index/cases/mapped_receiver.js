function f(x) {
  const a = arguments, s = Symbol("0");
  for (let i = 1; i < 80; i++) a[i] = i;
  a[s] = 3;
  const p = new Proxy(a, {
    get(t, k, r) {
      return Reflect.get(t, k, r);
    },
  });
  x = 5;
  const mapped = p[0];
  delete a[0];
  Object.defineProperty(a, "0", {
    get() {
      return this[s];
    },
    configurable: true,
  });
  const accessor = p[0];
  delete a[0];
  a[0] = 7;
  return mapped === 5 && accessor === 3 && p[0] === 7 && x === 5;
}
f(11);
