var ym = new Temporal.PlainYearMonth(2024, 2);
var md = new Temporal.PlainMonthDay(2, 29);
var locale = "en-u-ca-iso8601-hc-h23";
var f = Intl.DateTimeFormat(locale, { dateStyle: "full", timeStyle: "long" });
var time = new Temporal.PlainTime(1, 2, 3);
var a, b, c, d;
try {
  ym.toLocaleString("en");
} catch (e) {
  a = e;
}
try {
  md.toLocaleString(locale, { year: "numeric" });
} catch (e) {
  b = e;
}
try {
  time.toLocaleString(locale, { dateStyle: "short", timeStyle: "short" });
} catch (e) {
  c = e;
}
try {
  Intl.DateTimeFormat(locale, { timeStyle: "short" }).format(md);
} catch (e) {
  d = e;
}
a instanceof RangeError && b instanceof TypeError && c instanceof TypeError
  && d instanceof TypeError && ym.toLocaleString(locale) === "2024-02"
  && md.toLocaleString(locale, { month: "long", day: "numeric" })
    === "February 29"
  && f.format(ym) === "2024 February" && f.format(md) === "February 29"
  && f.format(time) === "01:02:03" && f.formatToParts(time)[0].type === "hour";
