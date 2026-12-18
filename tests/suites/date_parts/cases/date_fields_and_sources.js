var opts = { year: "numeric", month: "short", day: "numeric" };
var f = Intl.DateTimeFormat("en", opts);
var x = Date.UTC(2024, 1, 28);
var y = Date.UTC(2024, 1, 29);
var z = Date.UTC(2024, 2, 1);
var p = f.formatRangeToParts(y, x);
var shared = "", start = "", end = "", joined = "";
for (var i = 0; i < p.length; i++) {
  joined += p[i].value;
  if (p[i].source === "shared") shared += p[i].value;
  if (p[i].source === "startRange") start += p[i].value;
  if (p[i].source === "endRange") end += p[i].value;
}
opts.weekday = "short";
var week = Intl.DateTimeFormat("en", opts);
shared === "Feb  – , 2024" && start === "29" && end === "28"
  && f.formatRange(y, x) === joined && joined === "Feb 29 – 28, 2024"
  && f.formatRange(y, z) === "Feb 29 – Mar 1, 2024"
  && week.formatRange(x, y) === "Wed, Feb 28 – Thu, Feb 29, 2024";
