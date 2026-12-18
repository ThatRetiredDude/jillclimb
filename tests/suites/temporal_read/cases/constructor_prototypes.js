function F() {}
const proto = {};
let reads = 0;
const target = new Proxy(F, {
  get(f, k) {
    if (k === "prototype") {
      reads++;
      return proto;
    }
    return f[k];
  },
});
const d = Reflect.construct(Temporal.PlainDate, [2024, 2, 29], target);
reads === 1 && Object.getPrototypeOf(d) === proto
  && Temporal.PlainDate.from(d).day === 29;
