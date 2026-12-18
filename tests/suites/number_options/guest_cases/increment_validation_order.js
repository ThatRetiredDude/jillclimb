const N = Intl.NumberFormat;
function rejects(roundingPriority, expected) {
  let log = "";
  const opts = {
    minimumFractionDigits: 1,
    maximumFractionDigits: 2,
    get roundingIncrement() {
      log += "i";
      return 2;
    },
    roundingPriority,
    get trailingZeroDisplay() {
      log += "z";
      return "auto";
    },
    get compactDisplay() {
      log += "c";
      throw 42;
    },
  };
  try {
    new N("en", opts);
    return false;
  } catch (error) {
    return error instanceof expected && log === "iz";
  }
}
const p = new N("en", { style: "percent", roundingIncrement: 2 });
const u = new N("en", { style: "unit", unit: "meter", roundingIncrement: 2 });
const unit = u.resolvedOptions();
rejects("auto", RangeError) && rejects("morePrecision", TypeError)
  && p.resolvedOptions().style === "percent" && p.format("0.03") === "4%"
  && unit.style === "unit" && unit.minimumFractionDigits === 0
  && unit.maximumFractionDigits === 0 && u.format("3") === "4 m";
