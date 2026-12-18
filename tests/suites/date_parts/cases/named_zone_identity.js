function format(zone) {
  return Intl.DateTimeFormat("en", {
    timeZone: zone,
    timeZoneName: "long",
    hourCycle: "h23",
    hour: "numeric",
  });
}
var calcutta = format("ASIA/calcutta"), kolkata = format("Asia/Kolkata");
var gmt = format("etc/GMT"), utc = format("UTC"), zero = format("-00");
calcutta.resolvedOptions().timeZone === "Asia/Calcutta"
  && kolkata.resolvedOptions().timeZone === "Asia/Kolkata"
  && calcutta.format(0) === kolkata.format(0)
  && calcutta.format(-3000000000000) === kolkata.format(-3000000000000)
  && gmt.resolvedOptions().timeZone === "Etc/GMT"
  && gmt.format(0) === utc.format(0)
  && utc.format(0) === "00 Coordinated Universal Time"
  && zero.resolvedOptions().timeZone === "+00:00"
  && zero.format(0) === "00 GMT";
