var f = Intl.DateTimeFormat("en", { hour: "numeric" });
var date = new Temporal.PlainDate(2024, 1, 1);
var wrong = new Temporal.PlainDate(2024, 1, 1, "japanese");
var time = new Temporal.PlainTime(1);
var log = "", err = [];
var a = {
  valueOf() {
    log += "a";
    return NaN;
  },
};
var b = {
  valueOf() {
    log += "b";
    throw date;
  },
};
try {
  f.formatRange(a, wrong);
} catch (e) {
  err[0] = e;
}
try {
  f.formatRangeToParts(wrong, b);
} catch (e) {
  err[1] = e;
}
try {
  f.formatRange(wrong, time);
} catch (e) {
  err[2] = e;
}
try {
  f.formatRange(wrong, date);
} catch (e) {
  err[3] = e;
}
try {
  f.formatRange(date, wrong);
} catch (e) {
  err[4] = e;
}
log === "ab" && err[0] instanceof TypeError && err[1] === date
  && err[2] instanceof TypeError && err[3] instanceof RangeError
  && err[4] instanceof TypeError;
