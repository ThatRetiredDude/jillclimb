const z = new Temporal.Instant(1n).toZonedDateTimeISO("-02:30");
z.offset === "-02:30" && z.timeZoneId === "-02:30" && z.day === 31
  && z.toInstant().epochNanoseconds === 1n;
