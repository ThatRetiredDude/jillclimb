const N = Intl.NumberFormat;
const n = new N("en-u-nu-arab", { notation: "compact" });
const equal = n.formatRangeToParts(Infinity, Infinity);
const signed = n.formatRangeToParts(-Infinity, Infinity);
const mixed = n.formatRangeToParts(Infinity, 8n);
const meters = new N("en", {
  style: "unit",
  unit: "meter",
  unitDisplay: "long",
});
equal.map(p => p.type).join() === "approximatelySign,infinity"
  && equal.map(p => p.value).join("") === "~∞"
  && equal.every(p => p.source === "shared")
  && signed.filter(p => p.type === "infinity").map(p => p.source).join()
    === "startRange,endRange"
  && mixed.filter(p => p.source === "startRange").map(p => p.type).join()
    === "infinity"
  && mixed.filter(p => p.source === "endRange").map(p => p.value).join("")
    === "٨"
  && mixed.map(p => p.value).join("") === n.formatRange(Infinity, 8n)
  && meters.format(-Infinity) === "-∞ meters"
  && meters.format(NaN) === "NaN meters";
