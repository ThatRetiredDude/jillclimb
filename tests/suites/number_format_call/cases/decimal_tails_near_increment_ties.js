const options = {
  type: "ordinal",
  roundingMode: "halfEven",
  roundingIncrement: 2,
  minimumFractionDigits: 0,
  maximumFractionDigits: 0,
};
const nf = new Intl.NumberFormat("en", options);
const pr = new Intl.PluralRules("en", options);
const above = "1." + "0".repeat(800) + "1";
const below = "2." + "9".repeat(33);
nf.format("1") === "0" && nf.format("3") === "4"
  && nf.format(above) === "2" && nf.format(below) === "2"
  && nf.format("-" + below) === "-2"
  && pr.select(above) === "two" && pr.selectRange(below, 2n) === "two";
