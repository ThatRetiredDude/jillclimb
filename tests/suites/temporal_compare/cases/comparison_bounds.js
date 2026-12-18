const cmp = Temporal.Duration.compare;
const z = new Temporal.ZonedDateTime(8640000000000000000000n, "UTC");
const p = z.toPlainDate();
let rejected = false;
try {
  cmp("P1D", "-P1M", { relativeTo: z });
} catch (e) {
  rejected = e instanceof RangeError;
}
rejected && cmp("P1D", "-P1M", { relativeTo: p }) === 1
  && cmp("P200000001D", "-P1M", { relativeTo: p }) === 1;
