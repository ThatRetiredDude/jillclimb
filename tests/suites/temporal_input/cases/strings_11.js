Temporal.ZonedDateTime.from("1970-01-01T00:00Z[-05:00]", { offset: "ignore" })
  .epochNanoseconds === 0n;
