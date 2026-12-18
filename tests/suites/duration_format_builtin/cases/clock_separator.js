const f = new Intl.DurationFormat("de-u-nu-arabext", { style: "digital" });
const d = { hours: 1, minutes: 2, seconds: 3, milliseconds: 125 };
const parts = f.formatToParts(d);
const marks = parts.filter(part => part.value === "٫");
f.format(d) === "۱٫۰۲٫۰۳٫۱۲۵" && marks.length === 3
  && marks[0].type === "literal" && !("unit" in marks[0])
  && marks[1].type === "literal" && !("unit" in marks[1])
  && marks[2].type === "decimal" && marks[2].unit === "second";
