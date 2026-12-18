const N = Intl.NumberFormat;
const f = new N("tr-TR", { style: "percent" });
const parts = f.formatToParts(-12.5);
const signed = new N("tr", { style: "percent", signDisplay: "always" });
const arab = new N("tr-u-nu-arab", { style: "percent" });
const compact = new N("tr", { style: "percent", notation: "compact" });
N.supportedLocalesOf("tr-TR").join() === "tr-TR"
  && f.resolvedOptions().locale === "tr" && f.format(-0) === "-%0"
  && parts.map(p => p.type).join()
    === "minusSign,percentSign,integer,group,integer"
  && parts.map(p => p.value).join("") === "-%1.250"
  && signed.format("12.345") === "+%1.235"
  && compact.format(11n) === "%1,1\u00a0B"
  && f.formatRange(1, 2) === "%100 – %200"
  && arab.format(-1) === "\u061c-١٠٠٪\u061c"
  && new Intl.RelativeTimeFormat("tr").format(2, "day") === "2 gün sonra"
  && new Intl.DurationFormat("tr", { style: "long" }).format({ hours: 2 })
    === "2 saat"
  && new Intl.ListFormat("tr").format(["A", "B"]) === "A ve B";
