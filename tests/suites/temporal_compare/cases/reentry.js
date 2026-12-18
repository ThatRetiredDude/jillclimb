const cmp = Temporal.Duration.compare;
let log = "";
const a = {
  get days() {
    log += "a";
    return {
      valueOf() {
        log += "b";
        return 1;
      },
    };
  },
};
const b = {
  get hours() {
    log += "c";
    Object.defineProperty(a, "days", { value: 500 });
    return cmp("PT2H", "PT1H") + 22;
  },
};
const opts = {
  get relativeTo() {
    log += "d";
    return {
      year: 2024,
      month: 3,
      day: 10,
      get timeZone() {
        log += "e";
        return "America/New_York";
      },
    };
  },
};
cmp(a, b, opts) === 0 && log === "abcde";
