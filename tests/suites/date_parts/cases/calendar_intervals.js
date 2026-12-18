var x = Date.UTC(2024, 2, 9);
var y = Date.UTC(2024, 2, 10);
var z = Date.UTC(2024, 2, 11);
var h = Intl.DateTimeFormat("en-u-ca-hebrew");
var iso = Intl.DateTimeFormat("en-u-ca-iso8601", { dateStyle: "medium" });
var j = Intl.DateTimeFormat("en-u-ca-japanese");
h.formatRange(x, y) === "29 – 30 Adar I 5784"
  && h.formatRange(y, z) === "30 Adar I – 1 Adar II 5784"
  && iso.formatRange(y, z) === "2024 Mar 10 – 11"
  && j.formatRange(y, z) === "3/10/6 – 3/11/6 R";
