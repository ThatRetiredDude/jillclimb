var f = Intl.DateTimeFormat("en", { year: "numeric" });
var d = new Temporal.PlainDate(2024, 1, 1);
var z = new Temporal.ZonedDateTime(0n, "UTC");
var duration = new Temporal.Duration(1);
var fake = Object.create(Temporal.PlainDate.prototype);
function poison() {
  throw 17;
}
Object.defineProperty(d, Symbol.toPrimitive, { get: poison });
Object.defineProperty(d, "calendarId", { get: poison });
z.valueOf = poison;
var count = 0;
duration.valueOf = fake.valueOf = function() {
  count++;
  return 0;
};
var direct, brand;
try {
  f.format(z);
} catch (e) {
  direct = e;
}
try {
  Temporal.PlainTime.prototype.toLocaleString.call(d, {
    get length() {
      throw 18;
    },
  });
} catch (e) {
  brand = e;
}
direct instanceof TypeError && brand instanceof TypeError
  && f.format(d) === "2024" && f.formatToParts(d)[0].value === "2024"
  && f.formatRange(d, d) === "2024"
  && f.formatRangeToParts(d, d)[0].source === "shared"
  && f.format(duration) === "1970" && f.format(fake) === "1970" && count === 2;
