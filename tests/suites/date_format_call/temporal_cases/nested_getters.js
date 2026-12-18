var z = new Temporal.ZonedDateTime(0n, "-03:00"), count = 0;
var options = {
  hour: "numeric",
  hour12: false,
  get timeZone() {
    count++;
    if (count < 128) z.toLocaleString("en", options);
  },
};
var result;
try {
  result = z.toLocaleString("en", options);
} catch (_) {
  count = -1;
}
count === 128 && result === "21";
