const tm = new Temporal.PlainTime(0, 0, 59);
const inherited = {
  get fractionalSecondDigits() {
    this.roundingMode = "ceil";
    this.smallestUnit = "minute";
    return 1;
  },
};
tm.toString(Object.create(inherited)) === "00:01";
