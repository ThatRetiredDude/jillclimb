for (const notation of ["compact", "standard"]) {
  const n = new Intl.NumberFormat("de", { style: "percent", notation });
  const negative = n.formatRangeToParts(-0.09, -0.04);
  const sources = type =>
    negative.filter(p => p.type === type).map(p => p.source).join();
  if (
    sources("minusSign") !== "startRange,endRange"
    || sources("percentSign") !== "shared"
    || negative.map(p => p.value).join("") !== "-9 – -4\u00a0%"
    || n.formatRange(-0.09, 0.04) !== "-9–4\u00a0%"
    || n.formatRange(0.09, -0.04) !== "9 – -4\u00a0%"
    || n.formatRange(-0, 0) === n.formatRange(0, -0)
    || n.formatRangeToParts(-0.09, -0.09)[0].type !== "approximatelySign"
  ) throw 1;
}
true;
