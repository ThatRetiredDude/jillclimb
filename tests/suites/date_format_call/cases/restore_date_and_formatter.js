var fmt = Intl.DateTimeFormat("en-u-hc-h23", {
  timeZone: "US/Eastern",
  hour: "numeric",
  minute: "numeric",
  timeZoneName: "longOffset",
});
var date = new Date(1730611800000);
var saved = { f: fmt.format, d: date };
