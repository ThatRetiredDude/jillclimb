const N = Intl.NumberFormat;
const p = new N("en-u-nu-arabext", {
  style: "percent",
  signDisplay: "negative",
});
const e = new N("en-u-nu-arab", { notation: "scientific" });
const exponent = e.formatToParts("0.01");
p.format("-0.0049") === "۰٪" && p.format(-0) === "۰٪"
  && p.format("-0.005") === "\u200e-\u200e۱٪"
  && p.format(-1n) === "\u200e-\u200e۱۰۰٪"
  && exponent.map(p => p.type).join()
    === "integer,exponentSeparator,literal,exponentMinusSign,exponentInteger"
  && exponent.map(p => p.value).join("") === "١اس\u061c-٢"
  && e.format("0.01") === "١اس\u061c-٢";
