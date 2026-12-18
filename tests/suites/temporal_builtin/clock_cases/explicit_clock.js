let invalid = false;
try {
  Temporal.Now.plainTimeISO("+24:00");
} catch (e) {
  invalid = e instanceof RangeError;
}
const zone = "America/New_York";
const instant = Temporal.Now.instant();
const zoned = Temporal.Now.zonedDateTimeISO(zone);
invalid && Temporal.Now.timeZoneId() === "UTC"
  && instant.epochNanoseconds === BigInt(instant.epochMilliseconds) * 1000000n
  && zoned.toInstant().equals(instant)
  && Temporal.Now.plainDateISO(zone).equals(zoned.toPlainDate())
  && Temporal.Now.plainTimeISO(zone).equals(zoned.toPlainTime())
  && Temporal.Now.plainDateTimeISO(zone).equals(zoned.toPlainDateTime())
  && instant.epochMilliseconds;
