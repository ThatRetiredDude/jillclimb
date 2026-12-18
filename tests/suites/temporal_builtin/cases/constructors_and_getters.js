const d = new Temporal.PlainDate(2024, 2, 29);
d.dayOfYear === 60 && d.inLeapYear && d.monthCode === "M02"
  && d.calendarId === "iso8601";
