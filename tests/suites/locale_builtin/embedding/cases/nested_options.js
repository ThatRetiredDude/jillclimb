let log = "";
BigInt.prototype.toString = function() {
  throw 5;
};
const input = {
  toString() {
    log += "t";
    return "sh-UK";
  },
};
const loc = new Intl.Locale(input, {
  get language() {
    log += "l";
    return "de";
  },
  get variants() {
    log += "v";
    return {
      toString() {
        log += "s";
        return 1901n;
      },
    };
  },
  get firstDayOfWeek() {
    log += "w";
    return 5n;
  },
  get numeric() {
    log += "n";
    return {};
  },
});
log === "tlvswn" && loc.toString() === "de-Latn-GB-1901-u-fw-fri-kn"
  && loc.getWeekInfo().firstDay === 5 && loc.maximize() !== loc;
