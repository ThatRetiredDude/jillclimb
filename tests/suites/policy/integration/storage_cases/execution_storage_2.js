try {
  const nf = new Intl.NumberFormat("en", {
    style: "percent",
    notation: "compact",
  });
  let order = "";
  const first = {
    valueOf() {
      order += "L";
      return -10n;
    },
  };
  const last = {
    valueOf() {
      order += "R";
      return 20n;
    },
  };
  const parts = nf.formatRangeToParts(first, last);
  order === "LR"
    && parts.some(p => p.type === "minusSign" && p.source === "startRange")
    && parts.some(p =>
      p.type === "integer" && p.source === "endRange" && p.value === "2"
    )
    && parts.map(p => p.value).join("") === nf.formatRange(-10n, 20n)
    && nf.format(10n) === "1K%";
} catch (e) {
  false;
}
