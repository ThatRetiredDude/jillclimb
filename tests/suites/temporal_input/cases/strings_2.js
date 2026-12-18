Temporal.Instant.from({
  toString() {
    return "1970-01-01T00:01+00:01";
  },
}).epochNanoseconds === 0n;
