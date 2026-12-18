var date = new Temporal.PlainDate(2011, 12, 30);
var dt = new Temporal.PlainDateTime(2024, 3, 10, 2, 30);
var time = new Temporal.PlainTime(23, 59, 59, 999, 999, 999);
var instant = new Temporal.Instant(-1n);
var zone = new Temporal.ZonedDateTime(-1n, "US/Eastern");
var parts = {
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
  fractionalSecondDigits: 3,
  timeZoneName: "longOffset",
};
var loc = "en-u-hc-h23";
date.toLocaleString("en", { timeZone: "Pacific/Apia" }) === "12/30/2011"
  && dt.toLocaleString(loc, { timeZone: "America/New_York" })
    === "3/10/2024, 02:30:00"
  && time.toLocaleString(loc, parts) === "23:59:59.999"
  && instant.toLocaleString(loc, { timeZone: "+03:00" })
    === "1/1/1970, 02:59:59"
  && zone.toLocaleString(loc, parts) === "18:59:59.999 GMT-05:00"
  && new Temporal.ZonedDateTime(0n, "+01:30").toLocaleString(loc)
    === "1/1/1970, 01:30:00 GMT+1:30";
