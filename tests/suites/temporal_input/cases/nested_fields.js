let depth = 128;
const input = {
  get minute() {
    if (depth > 0) {
      depth--;
      return Temporal.PlainTime.from(input).minute;
    }
    return 11;
  },
};
try {
  Temporal.PlainTime.from(input).minute === 11 && depth === 0;
} catch (e) {
  false;
}
