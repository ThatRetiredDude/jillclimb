var digits = "9".repeat(513), value = BigInt(digits);
var fmt = Intl.NumberFormat("en", { useGrouping: false }), log = "";
var start = {
  valueOf() {
    log += "a";
    return value;
  },
};
var end = {
  valueOf() {
    log += "b";
    return 3.125;
  },
};
var parts = fmt.formatRangeToParts(start, end);
var bold = Intl.NumberFormat("en-u-nu-mathbold", { useGrouping: false });
log === "ab" && parts[0].value === digits && parts[0].source === "startRange"
  && parts[1].source === "shared" && parts[4].source === "endRange"
  && parts[4].value === "125" && fmt.format(digits) === "∞"
  && fmt.format(value) === digits
  && bold.formatToParts(value)[0].value === "𝟗".repeat(513)
  && fmt.formatRange("9007199254740993", 9007199254740993n)
    === "~9007199254740993";
