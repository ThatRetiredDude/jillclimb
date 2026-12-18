const i = new Temporal.Instant(0n);
const j = new Temporal.Instant(3900000000000n);
i.until(j).seconds === 3900
  && i.until(j, { largestUnit: "hours" }).minutes === 5;
