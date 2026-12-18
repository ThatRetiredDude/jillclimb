var N = Intl.NumberFormat;
var inactive = new N("ja", {
  minimumFractionDigits: Symbol(),
  maximumFractionDigits: 12n,
  minimumSignificantDigits: true,
  maximumSignificantDigits: "2",
});
var reads = "",
  options = {
    minimumFractionDigits: null,
    maximumFractionDigits: 2.999,
    get roundingMode() {
      reads += "r";
      this.maximumFractionDigits = 4;
      return "floor";
    },
  };
var active = new N("de", options);
function rejects(value, error) {
  try {
    new N("de", { maximumFractionDigits: value });
  } catch (e) {
    return e instanceof error;
  }
  return false;
}
inactive.resolvedOptions().maximumSignificantDigits === 2
  && reads === "r" && active.resolvedOptions().maximumFractionDigits === 2
  && active.format(1.239) === "1,23"
  && new N("de", { maximumFractionDigits: -0 }).resolvedOptions()
    .maximumFractionDigits === 0
  && rejects(100.00000000000001, RangeError) && rejects(-0.000001, RangeError)
  && rejects(NaN, RangeError) && rejects(Infinity, RangeError)
  && rejects(Symbol(), TypeError) && rejects(2n, TypeError);
