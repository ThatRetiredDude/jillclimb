let n = 0,
  total = 0,
  p = new Proxy(Object.create(null), {
    ownKeys() {
      return ["hidden", "x"];
    },
    getOwnPropertyDescriptor(t, k) {
      if (k === "hidden") return { configurable: true };
      if (++n < 32) { for (let sub in p) total++; }
      return { configurable: true, enumerable: true };
    },
  });
try {
  for (let key in p) total++;
} catch (e) {
  total = -1;
}
total === 32 && n === 32;
