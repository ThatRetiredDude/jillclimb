var fmt = Intl.DateTimeFormat("en-u-ca-chinese", {
  year: "2-digit",
  month: "long",
  day: "numeric",
  era: "long",
});
var d = Date.UTC(2023, 2, 22);
var p = fmt.formatToParts(d);
var heb = Intl.DateTimeFormat("en-u-ca-hebrew");
var date = new Date(Date.UTC(2024, 2, 11));
fmt.format(d) === "Second Monthbis 1, 2023(gui-mao)"
  && p[4].type === "relatedYear" && p[6].type === "yearName"
  && fmt.resolvedOptions().era === undefined
  && heb.format(d) === "29 Adar 5783"
  && heb.format(Date.UTC(2024, 2, 10)) === "30 Adar I 5784"
  && date.toLocaleDateString("en", { calendar: "HEBREW" }) === "1 Adar II 5784";
