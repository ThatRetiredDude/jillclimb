// Keep formatters with dissimilar option records and their lazily bound functions.
const locale = new Intl.Locale("hi-IN", {numberingSystem: "deva"});
const prices = new Intl.NumberFormat(locale, {style: "currency", currency: "INR"});
const clock = new Intl.DateTimeFormat("fr-FR", {
    dateStyle: "full", timeStyle: "long", timeZone: "America/New_York"
});
const collator = new Intl.Collator("de", {numeric: true, sensitivity: "base"});
const {format: price} = prices;
const {format: when} = clock;
const {compare} = collator;
const lists = new Intl.ListFormat("en", {type: "disjunction"});
const labels = new Intl.DisplayNames("en", {type: "region"});
const relative = new Intl.RelativeTimeFormat("en", {numeric: "auto"});
const plurals = new Intl.PluralRules("en", {type: "ordinal"});
const elapsed = new Intl.DurationFormat("en", {style: "digital", fractionalDigits: 3});
const segments = new Intl.Segmenter("en", {granularity: "word"}).segment("café 🐈 cat");
const words = segments[Symbol.iterator]();
const first = words.next().value;
function joinParts(parts) { return parts.map(p => p.value).join(""); }

// Use the spring transition to distinguish calendar days from exact durations.
const zone = "America/New_York";
const start = Temporal.ZonedDateTime.from("2024-03-09T12:00-05:00[America/New_York]");
const instant = start.toInstant();
const day = Temporal.Duration.from("P1DT0.123456789S");
const leap = Temporal.PlainDate.from({year: 2024, monthCode: "M02", day: 29});
const time = Temporal.PlainTime.from("12:34:56.789123456");
const local = leap.toPlainDateTime(time);
const annual = leap.toPlainMonthDay();
const month = leap.toPlainYearMonth();
const calendars = ["hebrew", "chinese", "islamic-civil", "japanese", "buddhist"]
    .map(name => leap.withCalendar(name));
const stamp = new Date(instant.epochMilliseconds);
const before = when(stamp);
first.isWordLike && first.segment === "café" && day.nanoseconds === 789;
