const names = new Intl.DisplayNames("en", {
  type: "currency",
  fallback: "none",
});
const codes = Intl.supportedValuesOf("currency");
for (const c of ["ADP", "DEM", "USD", "ZWR"]) {
  const fmt = new Intl.NumberFormat("en", { style: "currency", currency: c });
  if (
    !codes.includes(c) || typeof names.of(c) !== "string"
    || fmt.resolvedOptions().currency !== c
  ) throw c;
}
codes[0] = "XAD";
const fresh = Intl.supportedValuesOf("currency");
fresh[0] === "ADP" && names.of("ADP") === "Andorran Peseta"
  && names.of("XAD") === undefined && !fresh.includes("XAD");
