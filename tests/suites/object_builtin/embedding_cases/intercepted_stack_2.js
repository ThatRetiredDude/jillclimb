let n = 0,
  count = 0,
  t = {},
  p = new Proxy(t, {
    defineProperty(obj, k, d) {
      count++;
      return Reflect.defineProperty(obj, k, d);
    },
  });
let attrs = {
  get key() {
    n++;
    if (n < 64) Object.defineProperties(n % 2 ? t : p, attrs);
    return { value: 1 };
  },
};
Object.defineProperties(p, attrs) === p && t.key === 1 && n === 64
  && count === 32;
