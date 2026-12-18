var fmt = Intl.NumberFormat("en", {
  signDisplay: "never",
  maximumSignificantDigits: 21,
});
var a = "12.1234567890123456789", b = "12.1234567890123456788";
var zeros = fmt.formatRangeToParts(-0, 0n);
zeros.length === 2 && zeros[0].type === "approximatelySign"
  && zeros[0].source === "shared" && zeros[1].type === "integer"
  && zeros[1].value === "0" && zeros[1].source === "shared"
  && fmt.formatRange(-Infinity, Infinity) === "~∞"
  && Number(a) === Number(b) && fmt.formatRange(a, b) === a + "–" + b;
