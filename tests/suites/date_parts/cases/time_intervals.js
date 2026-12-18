var f = Intl.DateTimeFormat("en", {
  day: "numeric",
  month: "short",
  hour: "numeric",
  minute: "numeric",
  timeZoneName: "short",
});
var p = f.formatRangeToParts(0, 3600000);
f.formatRange(0, 3600000) === "Jan 1, 12:00 – 1:00 AM UTC"
  && p[0].source === "shared" && p[4].source === "startRange"
  && p[p.length - 1].source === "shared"
  && f.formatRange(0, 43200000) === "Jan 1, 12:00 AM – 12:00 PM UTC";
