const d = Temporal.PlainDate.from({ year: 2024, monthCode: "M02", day: 99 });
d.day === 29 && d.with({ year: 2023 }).day === 28
  && d.with({ month: 12 }).monthCode === "M12";
