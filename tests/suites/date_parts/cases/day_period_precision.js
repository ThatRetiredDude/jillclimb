var f = Intl.DateTimeFormat("en", { dayPeriod: "long" });
var g = Intl.DateTimeFormat("en", {
  hour: "numeric",
  minute: "numeric",
  dayPeriod: "narrow",
});
var noon = 43200000, later = noon + 61000;
var shared = f.formatRangeToParts(noon, later);
var distinct = g.formatRangeToParts(noon, later);
f.format(0) === "in the morning" && f.format(-1) === "at night"
  && f.format(later) === "noon" && f.format(64800000) === "in the evening"
  && shared.length === 1 && shared[0].type === "dayPeriod"
  && shared[0].value === "noon" && shared[0].source === "shared"
  && g.format(noon + 59999) === "12:00 n"
  && g.format(later) === "12:01 in the afternoon"
  && distinct[4].value === "n" && distinct[4].source === "startRange"
  && distinct[distinct.length - 1].source === "endRange";
