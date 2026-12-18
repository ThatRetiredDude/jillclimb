let count = 64;
const bag = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k === "hour") {
        if (count > 0) {
          count--;
          return Temporal.PlainTime.from(r).hour;
        }
        return 13;
      }
    },
  },
);
try {
  Temporal.PlainTime.from(bag).hour === 13 && count === 0;
} catch (e) {
  false;
}
