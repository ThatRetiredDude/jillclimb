var fmt = Intl.DateTimeFormat("en", {
  calendar: "japanese",
  year: "numeric",
  timeZone: "Asia/Tokyo",
});
var t = Date.UTC(2019, 3, 30, 15);
var p = fmt.formatRangeToParts(t - 1, t);
var lunar = Intl.DateTimeFormat("en-u-ca-chinese", { year: "numeric" });
var year = Date.UTC(2024, 0, 1);
var spring = Date.UTC(2024, 1, 10);
p[0].source === "startRange" && p[p.length - 1].source === "endRange"
  && fmt.formatRange(t - 1, t) === "31 Heisei – 1 Reiwa"
  && lunar.formatRange(year - 1, year) === "2023(gui-mao)"
  && lunar.formatRange(spring - 1, spring) === "2023(gui-mao) – 2024(jia-chen)";
