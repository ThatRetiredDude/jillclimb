function ny(d, h, m) {
  return new Temporal.PlainDateTime(2024, 3, d, h, m)
    .toZonedDateTime("America/New_York");
}
ny(10, 12, 0).round("day").day === 10 && ny(10, 12, 30).round("day").day === 11;
