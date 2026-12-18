const from = Temporal.ZonedDateTime.from;
const lower = "-271821-04-19T23:00-01:00[-01:00]";
const upper = "+275760-09-13T01:00+01:00[+01:00]";
const min = from(lower, { offset: "use" }), max = from(upper);
min.epochNanoseconds === -8640000000000000000000n
  && max.epochNanoseconds === 8640000000000000000000n
  && min.equals(from(lower, { offset: "ignore" }))
  && Temporal.ZonedDateTime.compare(max, upper) === 0;
