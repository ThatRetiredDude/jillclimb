try {
  next.until(other, { largestUnit: "day" });
  false;
} catch (e) {
  e instanceof RangeError;
}
