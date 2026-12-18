function inspect(
  locale,
  currency,
  signDisplay,
  currencySign,
  a,
  b,
  expected,
  sources,
) {
  var n = new Intl.NumberFormat(locale, {
    style: "currency",
    currency,
    signDisplay,
    currencySign,
    maximumFractionDigits: 0,
  });
  var text = "", fields = "";
  for (var p of n.formatRangeToParts(a, b)) {
    text += p.value;
    fields += p.source === "shared" ? "=" : p.source === "startRange"
      ? "<"
      : p.source === "endRange"
      ? ">"
      : "?";
  }
  return text === expected && text === n.formatRange(a, b)
    && fields === sources;
}
inspect("en", "USD", "auto", "standard", 2n, 7, "$2 – $7", "<<=>>")
  && inspect("en", "USD", "always", "standard", 2n, 7, "+$2–7", "==<=>")
  && inspect(
    "pt-PT",
    "EUR",
    "always",
    "standard",
    2,
    7n,
    "+2 - 7\u00a0€",
    "=<=>==",
  )
  && inspect("en", "USD", "auto", "accounting", -2, -7n, "($2–7)", "==<=>=")
  && inspect("en", "USD", "auto", "accounting", -2, 7n, "($2) – $7", "<<<<=>>")
  && inspect("en", "USD", "auto", "standard", 2.1, "2", "~$2", "===");
