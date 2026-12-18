const N = Intl.NumberFormat;
const gbp = { style: "currency", currency: "GBP" };
const base = new N("ar", gbp), south = new N("ar-SS", gbp);
const signed = new N("ar-SS-u-nu-latn", {
  style: "percent",
  signDisplay: "always",
});
const other = new N("ar-SS-u-nu-latn", { numberingSystem: "arabext" });
N.supportedLocalesOf(["ar", "ar-SS"]).join() === "ar,ar-SS"
  && base.resolvedOptions().numberingSystem === "latn"
  && south.resolvedOptions().locale === "ar-SS"
  && south.resolvedOptions().numberingSystem === "arab"
  && base.format(-1) === "\u200f\u200e-1.00\u00a0UK£"
  && south.format(-1) === "\u061c-\u200f١٫٠٠\u00a0GB£"
  && south.formatRange(1, 2) === "\u200f١٫٠٠–٢٫٠٠\u00a0GB£"
  && signed.resolvedOptions().locale === "ar-SS-u-nu-latn"
  && signed.format("0.245") === "\u200e+25\u200e%\u200e"
  && new N("ar-SS", { numberingSystem: "latn" }).formatRange(1, 2) === "1–2"
  && other.resolvedOptions().locale === "ar-SS"
  && other.format(-1234n) === "\u200e-\u200e۱٬۲۳۴"
  && new N("ar-SS", { notation: "scientific" }).format(0.01) === "١أس\u061c-٢";
