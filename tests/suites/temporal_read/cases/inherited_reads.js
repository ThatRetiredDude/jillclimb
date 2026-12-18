let log = "";
const base = new Proxy(
  { year: 2024, month: 2, day: 29 },
  {
    get(t, k, r) {
      if (r !== bag) throw 1;
      log += k + " ";
      if (k === "month")
        return {
          valueOf() {
            log += "number ";
            return t[k];
          },
        };
      return t[k];
    },
  },
);
const bag = Object.create(base);
const opts = new Proxy(
  {},
  {
    get(t, k) {
      log += k;
      return "reject";
    },
  },
);
Temporal.PlainDate.from(bag, opts).day === 29
  && log === "calendar day month number monthCode year overflow";
