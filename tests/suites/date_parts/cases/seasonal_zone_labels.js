var t = Date.UTC(2024, 2, 10, 7);
var options = {
  timeZone: "US/Eastern",
  timeZoneName: "short",
  hourCycle: "h23",
  hour: "numeric",
};
var f = Intl.DateTimeFormat("en", options);
options.timeZoneName = "longGeneric";
var g = Intl.DateTimeFormat("en", options);
var r = f.formatRangeToParts(t - 1, t);
f.format(t - 1) === "01 EST" && f.format(t) === "03 EDT"
  && g.format(t - 1) === "01 Eastern Time" && g.format(t) === "03 Eastern Time"
  && r[2].source === "startRange" && r[2].type === "timeZoneName"
  && r[2].value === "EST" && r[r.length - 1].source === "endRange"
  && r[r.length - 1].value === "EDT";
