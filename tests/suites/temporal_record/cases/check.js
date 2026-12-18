remember() === span && span.link === date && date.link === zoned
  && zoned.link === span
  && date.calendarId === "japanese" && date.era === "reiwa"
  && date.eraYear === 6
  && zoned.hoursInDay === 25 && zoned.offset === "-05:00"
  && zoned.timeZoneId === "US/Eastern"
  && zoned.nanosecond === 1
  && zoned.with({ minute: 15 }).offset === zoned.offset
  && time.equals(zoned) && instant.epochNanoseconds === -1n
  && instant.epochMilliseconds === -1
  && Object.getPrototypeOf(local) === Parent.prototype
  && Temporal.PlainDateTime.from(local).hour === 7
  && month.toJSON() === "2024-11-21[u-ca=gregory]"
  && day.toJSON() === "2000-02-29[u-ca=gregory]"
  && span.months === 5 && span.nanoseconds === 9007199254740992;
