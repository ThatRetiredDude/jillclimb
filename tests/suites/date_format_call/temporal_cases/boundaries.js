var first = new Temporal.PlainYearMonth(-271821, 4);
var last = new Temporal.PlainYearMonth(275760, 9, "iso8601", 30);
var min = new Temporal.PlainDateTime(-271821, 4, 19, 0, 0, 0, 0, 0, 1);
var max = new Temporal.PlainDateTime(275760, 9, 13, 23, 59, 59, 999, 999, 999);
var f = Intl.DateTimeFormat("en-u-ca-iso8601", { timeZone: "+23:59" });
var t = Intl.DateTimeFormat("en-u-hc-h23", {
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
  fractionalSecondDigits: 3,
});
f.format(first) === "271822-04" && f.format(last) === "275760-09"
  && t.format(min) === "00:00:00.000" && t.format(max) === "23:59:59.999";
