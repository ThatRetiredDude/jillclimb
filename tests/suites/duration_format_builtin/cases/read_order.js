let log = "";
function n(k, v) {
  log += k;
  return {
    valueOf() {
      log += ".";
      return v;
    },
  };
}
function s(k, v) {
  log += k;
  return {
    toString() {
      log += ".";
      return v;
    },
  };
}
const locales = {
  get length() {
    return n("L", 1);
  },
  get 0() {
    return s("E", "en");
  },
};
const options = {
  get localeMatcher() {
    return s("M", "lookup");
  },
  get numberingSystem() {
    return s("N", "latn");
  },
  get style() {
    return s("S", "digital");
  },
  get days() {
    return s("D", "short");
  },
  get daysDisplay() {
    return s("d", "auto");
  },
  get fractionalDigits() {
    return n("F", 2);
  },
};
const f = new Intl.DurationFormat(locales, options);
const result = f.format({
  get minutes() {
    return n("m", 1);
  },
  get hours() {
    return n("h", 0);
  },
  get microseconds() {
    return n("u", 0);
  },
});
log === "L.E.M.N.S.D.d.F.h.u.m." && result === "0:01:00.00";
