var locale = "en-u-ca-iso8601-hc-h23";
var empty = Intl.DateTimeFormat(locale);
var explicit = Intl.DateTimeFormat(locale, {
  year: "numeric",
  month: "numeric",
  day: "numeric",
});
var time = new Temporal.PlainTime(1, 2, 3);
var md = new Temporal.PlainMonthDay(2, 9);
var zone = new Temporal.ZonedDateTime(0n, "+01:30");
var bound = empty.format;
bound(0) === explicit.format(0);
