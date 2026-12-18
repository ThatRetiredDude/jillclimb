try {
  i.toString({ smallestUnit: "day", timeZone: null });
  false;
} catch (e) {
  e instanceof RangeError;
}
