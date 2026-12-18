const half = new Temporal.Duration(0, 0, 0, 14, 12);
const start = new Temporal.PlainDate(2024, 2, 1);
half.total({ unit: "month", relativeTo: start }) === 0.5;
