// Formatting an interval should agree with its parts, independent of locale punctuation.
(function() {
  if (
    prices.format !== price || clock.format !== when
    || collator.compare !== compare
  )
    return "bound methods";
  if (
    locale.maximize().minimize().numberingSystem !== "deva"
    || Intl.getCanonicalLocales([locale, "hi-in-u-nu-deva"]).length !== 1
    || prices.resolvedOptions().currency !== "INR"
    || !price(1234567n).includes("७")
    || prices.formatRange(10, 50)
      !== joinParts(prices.formatRangeToParts(10, 50))
  )
    return "numbers";
  if (
    compare("Ä2", "a10") >= 0 || compare("a\u0308", "Ä") !== 0
    || lists.format(["a", "b"]) !== "a or b" || !labels.of("JP")
    || relative.format(-1, "day") !== "yesterday"
    || plurals.select(22) !== "two"
    || elapsed.format("PT1M1.239S") !== "0:01:01.239"
  ) return "locale data";
  if (
    segments.containing(6).segment !== "🐈"
    || [...words].filter(p => p.isWordLike).map(p => p.segment).join() !== "cat"
  )
    return "word cursor";
  const end = start.add({ days: 1 });
  if (
    !new Temporal.ZonedDateTime(instant.epochNanoseconds, zone).equals(start)
    || end.hour !== 12 || end.hoursInDay !== 23 || end.since(start).hours !== 23
    || start.getTimeZoneTransition("next").offset !== "-04:00"
    || Temporal.Duration.compare(day, "PT24H", { relativeTo: start }) !== -1
    || day.round({
      smallestUnit: "hour",
      largestUnit: "hour",
      relativeTo: start,
    }).hours !== 23
    || start.add(day).epochNanoseconds
      !== instant.epochNanoseconds + 82800123456789n
  )
    return "civil day";
  // A restored zone preserves the exact origin of sub-day differences.
  const later = end.getTimeZoneTransition("next");
  const earlier = later.subtract({ hours: 6 });
  if (!later.add(later.until(earlier, { largestUnit: "day" })).equals(earlier))
    return "repeated hour";
  const finish = new Date(end.epochMilliseconds);
  if (
    when(stamp) !== before
    || stamp.toISOString() !== instant.toString({ fractionalSecondDigits: 3 })
    || clock.formatRange(stamp, finish)
      !== joinParts(clock.formatRangeToParts(stamp, finish))
  )
    return "date range";
  if (
    annual.toPlainDate({ year: 2023 }).day !== 28 || month.daysInMonth !== 29
    || !month.toPlainDate({ day: 29 }).equals(leap)
    || local.round("millisecond").toString() !== "2024-02-29T12:34:56.789"
    || !local.toZonedDateTime(zone).toPlainTime().equals(time)
  ) return "plain types";
  for (const date of calendars) {
    const { calendarId, year, monthCode, day } = date;
    const rebuilt = Temporal.PlainDate.from({
      calendar: calendarId,
      year,
      monthCode,
      day,
    });
    if (
      !rebuilt.equals(date) || Temporal.PlainDate.compare(rebuilt, leap) !== 0
    )
      return "calendar fields";
  }
  return true;
})();
