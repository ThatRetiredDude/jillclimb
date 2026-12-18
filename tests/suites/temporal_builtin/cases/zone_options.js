const dt = new Temporal.PlainDateTime(2024, 3, 10, 2, 30);
const early = dt.toZonedDateTime("America/New_York", {
  disambiguation: "earlier",
});
early.hour === 1 && early.offset === "-05:00";
