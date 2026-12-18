const z = new Temporal.ZonedDateTime(0n, "UTC");
let events = "";
function option(mark, s) {
  events += mark;
  return {
    toString() {
      events += ".";
      return s;
    },
  };
}
const o = {
  get timeZoneName() {
    return option("Z", "critical");
  },
  get smallestUnit() {
    return option("S", "minute");
  },
  get roundingMode() {
    return option("R", "ceil");
  },
  get offset() {
    return option("O", "never");
  },
  get fractionalSecondDigits() {
    return option("F", "auto");
  },
  get calendarName() {
    return option("C", "critical");
  },
};
z.toString(o) === "1970-01-01T00:00[!UTC][!u-ca=iso8601]"
  && events === "C.F.O.R.S.Z.";
