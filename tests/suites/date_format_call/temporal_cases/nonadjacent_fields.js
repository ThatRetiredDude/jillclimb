var t = new Temporal.PlainTime(12, 0, 1, 5);
var opts = { minute: "numeric", fractionalSecondDigits: 3 };
var f = Intl.DateTimeFormat("en", opts);
var g = Intl.DateTimeFormat("en", {
  hour: "numeric",
  second: "2-digit",
  fractionalSecondDigits: 3,
  dayPeriod: "narrow",
});
var earlier = new Temporal.PlainTime(12, 0, 0, 5);
var p = g.formatRangeToParts(earlier, t);
var seconds = "", joined = "";
for (var i = 0; i < p.length; i++) {
  if (p[i].type === "second") seconds += p[i].source + p[i].value;
  joined += p[i].value;
}
f.resolvedOptions().second === "2-digit"
  && f.resolvedOptions().minute === "2-digit"
  && f.format(t) === "00:01.005"
  && f.format(43201005) === t.toLocaleString("en", opts)
  && g.resolvedOptions().second === "numeric"
  && g.resolvedOptions().minute === undefined
  && g.format(t) === "12 in the afternoon (second: 1.005)"
  && g.format(earlier) === "12 n (second: 0.005)"
  && seconds === "startRange0endRange1" && g.formatRange(earlier, t) === joined;
