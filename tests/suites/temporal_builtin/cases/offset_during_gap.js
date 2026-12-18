const wall = "2024-03-10T02:30:00.012345678-05:00[America/New_York]";
const from = Temporal.ZonedDateTime.from;
let rejected;
try {
  from(wall, { disambiguation: "later" });
} catch (e) {
  rejected = e instanceof RangeError;
}
const earlier = from(wall, { offset: "ignore", disambiguation: "earlier" });
const later = from(wall, { offset: "use", disambiguation: "reject" });
const fixed = earlier.withTimeZone("-05:00");
rejected && earlier.hour === 1 && later.hour === 3 && later.hoursInDay === 23
  && later.epochNanoseconds - earlier.epochNanoseconds === 3600000000000n
  && later.offsetNanoseconds - earlier.offsetNanoseconds === 3600000000000
  && later.nanosecond === 678 && fixed.hoursInDay === 24
  && fixed.getTimeZoneTransition("previous") === null
  && fixed.toPlainTime().toString({ smallestUnit: "millisecond" })
    === "01:30:00.012";
