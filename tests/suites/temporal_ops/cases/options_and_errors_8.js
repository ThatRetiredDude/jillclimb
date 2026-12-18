new Temporal.Instant(1n).add({ nanoseconds: 2 }, opts).epochNanoseconds === 3n
  && reads === "";
