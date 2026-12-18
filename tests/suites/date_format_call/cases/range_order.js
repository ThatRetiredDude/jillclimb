var fmt = Intl.DateTimeFormat();
var log = "", marker = {};
var start = {
  valueOf() {
    log += "a";
    return NaN;
  },
};
var end = {
  valueOf() {
    log += "b";
    throw marker;
  },
};
var missing, type, thrown, invalid;
try {
  fmt.formatRange(start);
} catch (err) {
  missing = err;
}
try {
  fmt.formatRange(Symbol.iterator, end);
} catch (err) {
  type = err;
}
try {
  fmt.formatRangeToParts(start, end);
} catch (err) {
  thrown = err;
}
try {
  fmt.format({ valueOf() {} });
} catch (err) {
  invalid = err;
}
log === "ab" && missing instanceof TypeError && type instanceof TypeError
  && thrown === marker && invalid instanceof RangeError
  && fmt.formatToParts(new Date(0))[0].value === "1";
