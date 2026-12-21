// A difference with no calendar days starts at the receiver's exact instant.
(() => {
  const options = { largestUnit: "day" };
  for (const suffix of [
    "+02:00[Europe/Berlin]",
    "+01:00[Europe/Berlin]",
    "+02:00[Antarctica/Troll]",
    "+00:00[Antarctica/Troll]",
  ]) {
    const start = Temporal.ZonedDateTime.from(
      `2022-10-30T02:30${suffix}`,
    );
    for (const hours of [-5, 23]) {
      const end = start.add({ hours });
      const delta = start.until(end, options);
      const duration = Temporal.Duration.from({ hours });
      const normalized = duration.round({
        largestUnit: "day",
        relativeTo: start,
      });
      if (
        delta.days !== 0 || delta.hours !== hours
        || start.until(end).hours !== hours
        || start.since(end, options).hours !== -hours
        || !start.add(delta).equals(end)
        || !start.add(normalized).equals(end)
      ) return false;
    }

    // Rounding carries at the actual length of the day from this occurrence.
    for (const days of [-1, 1]) {
      const boundary = start.add({ days });
      const near = boundary.subtract({ minutes: 15 * days });
      const rounded = start.until(near, {
        largestUnit: "day",
        smallestUnit: "hour",
        roundingMode: "halfExpand",
      });
      if (rounded.days !== days || rounded.hours !== 0) return false;
    }
  }
  return true;
})();
