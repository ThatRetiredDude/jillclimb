const j = Temporal.PlainDate.from({
  calendar: "japanese",
  era: "reiwa",
  eraYear: 1,
  month: 5,
  day: 1,
});
j.year === 2019 && j.with({ month: 4 }).era === "heisei";
