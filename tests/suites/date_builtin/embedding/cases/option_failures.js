var d = new Date(0);
var bad = {
  get length() {
    throw d;
  },
  get hour() {
    throw d;
  },
};
var a = new Date(NaN).toLocaleString(bad, bad);
var b, c, e;
try {
  d.toLocaleDateString(["en", "bad_tag"], bad);
} catch (err) {
  b = err;
}
try {
  d.toLocaleDateString("en", bad);
} catch (err) {
  c = err;
}
try {
  d.toLocaleDateString("en", { hour: { toString() {} } });
} catch (err) {
  e = err;
}
a === "Invalid Date" && b instanceof RangeError && c === d
  && e instanceof RangeError;
