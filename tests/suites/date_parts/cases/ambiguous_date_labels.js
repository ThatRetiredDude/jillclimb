var f = Intl.DateTimeFormat("en", {
  month: "narrow",
  day: "numeric",
  year: "2-digit",
});
var x = Date.UTC(1970, 0, 9);
var y = Date.UTC(1970, 5, 9);
var z = Date.UTC(2070, 0, 9);
var a = f.formatRangeToParts(x, y);
var b = f.formatRangeToParts(x, z);
f.format(x) === f.format(y) && f.format(y) === f.format(z)
  && f.formatRange(x, y) === "J 9 – J 9, 70"
  && f.formatRange(x, z) === "J 9, 70 – J 9, 70"
  && a[0].source === "startRange" && a[4].source === "endRange"
  && a[a.length - 1].source === "shared"
  && b[4].source === "startRange" && b[b.length - 1].source === "endRange";
