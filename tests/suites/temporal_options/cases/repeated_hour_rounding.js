// Rounding within a long day cannot turn 24 elapsed hours into 25.
(() => {
  const start = Temporal.ZonedDateTime.from(
    "2024-04-06T23:40-04:00[America/Santiago]",
  );
  const end = start.subtract({ hours: 24 });
  const options = { largestUnit: "day", smallestUnit: "minute" };
  const delta = start.until(end, options);
  return end.day === start.day && delta.days === 0 && delta.hours === -24
    && start.add(delta).equals(end);
})();
