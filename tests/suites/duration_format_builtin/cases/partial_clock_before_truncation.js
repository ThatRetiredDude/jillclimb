const f = new Intl.DurationFormat("en", {
  minutes: "numeric",
  minutesDisplay: "auto",
  secondsDisplay: "auto",
  fractionalDigits: 2,
});
const d = { hours: -1, nanoseconds: -1 };
const parts = f.formatToParts(d);
f.format(d) === "-1 hr, 00.00"
  && parts.map(p => p.value).join("") === f.format(d)
  && parts.filter(p => !("unit" in p)).map(p => p.value).join("") === ", "
  && !parts.some(p => p.unit === "minute")
  && f.format({ hours: -1 }) === "-1 hr";
