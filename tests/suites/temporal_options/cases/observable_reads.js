const d = new Temporal.Duration(0, 0, 0, 0, 0, 45);
let log = "";
function text(c, s) {
  log += c;
  return {
    toString() {
      log += ".";
      return s;
    },
  };
}
const opts = {
  get largestUnit() {
    return text("L", "hour");
  },
  get relativeTo() {
    log += "T";
    return new Temporal.PlainDate(2020, 1, 1);
  },
  get roundingIncrement() {
    log += "I";
    return {
      valueOf() {
        log += ".";
        return 30;
      },
    };
  },
  get roundingMode() {
    return text("R", "halfExpand");
  },
  get smallestUnit() {
    return text("S", "minute");
  },
};
d.round(opts).hours === 1 && log === "L.TI.R.S.";
