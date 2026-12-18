Temporal.Instant.from("1970-01-01T00:00:00.000000001Z[u-ca=bad]")
  .epochNanoseconds === 1n;
