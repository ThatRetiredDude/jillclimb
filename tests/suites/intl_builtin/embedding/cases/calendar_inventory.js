const ids = Intl.supportedValuesOf("calendar");
const expected = [
  "buddhist",
  "chinese",
  "coptic",
  "dangi",
  "ethioaa",
  "ethiopic",
  "gregory",
  "hebrew",
  "indian",
  "islamic-civil",
  "islamic-tbla",
  "islamic-umalqura",
  "iso8601",
  "japanese",
  "persian",
  "roc",
];
const date = new Temporal.PlainDate(2026, 7, 1);
function resolves(input, name) {
  const f = new Intl.DateTimeFormat("en", { calendar: input });
  return f.resolvedOptions().calendar === name
    && date.withCalendar(input).calendarId === name;
}
let count = 0;
for (let i = 0; i < ids.length; ++i) {
  if (ids[i] === expected[i] && resolves(ids[i], ids[i])) ++count;
}
ids.length === expected.length && resolves("islamicc", "islamic-civil")
  && resolves("ethiopic-amete-alem", "ethioaa") && count;
