let events = "";
const target = new Proxy(function() {}, {
  get(t, k) {
    events += k;
    return null;
  },
});
const duration = Reflect.construct(Temporal.Duration, [0, -1], target);
const date = new Temporal.PlainDate(2024, 1, 31);
const result = date.subtract(duration, {
  get overflow() {
    events += "c";
    return "constrain";
  },
});
let rejected;
try {
  date.subtract(duration, {
    get overflow() {
      events += "r";
      return "reject";
    },
  });
} catch (e) {
  rejected = e instanceof RangeError;
}
rejected && events === "prototypecr" && duration.months === -1
  && result.month === 2 && result.day === 29;
