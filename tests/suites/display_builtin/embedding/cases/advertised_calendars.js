const labels = new Intl.DisplayNames("en", {
  type: "calendar",
  fallback: "none",
});
const ids = Intl.supportedValuesOf("calendar");
let found = 0;
for (const id of ids) {
  const value = labels.of(id);
  if (typeof value === "string" && value !== "" && value !== id) found++;
}
let malformed = false;
try {
  labels.of("gregorian");
} catch (e) {
  malformed = e instanceof RangeError;
}
malformed && labels.of("qqqqqq") === undefined
  && labels.of("gregory") === "Gregorian Calendar"
  && ids.length > 0 && found === ids.length;
