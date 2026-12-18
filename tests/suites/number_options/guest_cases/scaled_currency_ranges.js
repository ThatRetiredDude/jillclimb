const options = {
  style: "currency",
  currency: "USD",
  currencySign: "accounting",
  notation: "compact",
  compactDisplay: "long",
};
const usd = new Intl.NumberFormat("en", options);
const brackets = usd.formatRangeToParts(-3000n, -5000000)
  .filter(p => p.value === "(" || p.value === ")");
options.signDisplay = "never";
const unsigned = new Intl.NumberFormat("en", options);
options.currencyDisplay = "code";
options.signDisplay = "auto";
const code = new Intl.NumberFormat("de", options);
usd.format(-0) === "($0)" && usd.format("-12345") === "($12 thousand)"
  && usd.formatRange(-3000n, -5000000) === "($3 thousand) – ($5 million)"
  && brackets.map(p => p.source).join()
    === "startRange,startRange,endRange,endRange"
  && unsigned.format(-3000) === "$3 thousand"
  && code.format(2000) === "2 Tausend\u00a0USD";
