var f = Intl.DateTimeFormat("de-AT-u-hc-h23", {
  timeZone: "UTC",
  hour: "numeric",
});
var display = f.format;
f.resolvedOptions().locale;
