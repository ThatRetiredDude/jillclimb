new Temporal.Instant(-1n).round({
  smallestUnit: "second",
  roundingMode: "trunc",
})
  .epochNanoseconds === -1000000000n;
