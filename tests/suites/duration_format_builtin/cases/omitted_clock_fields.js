const f = new Intl.DurationFormat("de", {
  style: "digital",
  hoursDisplay: "auto",
  minutesDisplay: "auto",
  secondsDisplay: "auto",
});
const g = new Intl.DurationFormat("de", {
  minutes: "numeric",
  minutesDisplay: "auto",
});
f.format({ years: 1, days: 1, milliseconds: 17 }) === "1 J, 1 Tg. und 00,017"
  && f.format({
    seconds: 2,
    milliseconds: 1,
    microseconds: 8226040,
    nanoseconds: 2,
  }) === "10,227040002"
  && g.format({ hours: 1, seconds: 1 }) === "1 Std., 01";
