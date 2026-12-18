const early = Temporal.Instant.from("1840-01-01T00:00Z");
function linked(id, region, link, historical) {
  const z = new Temporal.ZonedDateTime(0n, id);
  const city = z.withTimeZone(region);
  return z.timeZoneId === id && z.offset === city.offset && z.equals(city)
    && city.equals(z.withTimeZone(link))
    && Temporal.ZonedDateTime.compare(z, city) === 0
    && early.toZonedDateTimeISO(id).offset === historical
    && early.toZonedDateTimeISO(region).offset === historical;
}
linked("CST6CDT", "America/Chicago", "US/Central", "-05:50:36")
  && linked("EST5EDT", "America/New_York", "US/Eastern", "-04:56:02")
  && linked("MST7MDT", "America/Denver", "US/Mountain", "-06:59:56")
  && linked("PST8PDT", "America/Los_Angeles", "US/Pacific", "-07:52:58");
