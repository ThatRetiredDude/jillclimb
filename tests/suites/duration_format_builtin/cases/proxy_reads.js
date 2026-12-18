let log = "";
const opts = new Proxy(
  { style: "digital" },
  {
    get(t, k, r) {
      if (r !== opts) throw 1;
      log += k + " ";
      return t[k];
    },
  },
);
const f = new Intl.DurationFormat("en", opts);
log
  === "localeMatcher numberingSystem style years yearsDisplay months monthsDisplay weeks weeksDisplay days daysDisplay hours hoursDisplay minutes minutesDisplay seconds secondsDisplay milliseconds millisecondsDisplay microseconds microsecondsDisplay nanoseconds nanosecondsDisplay fractionalDigits ";
