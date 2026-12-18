const N = Intl.NumberFormat;
const eur = new N("ar", {
  style: "currency",
  currency: "EUR",
  signDisplay: "always",
  currencySign: "accounting",
});
const usd = new N("ar", {
  style: "currency",
  currency: "USD",
  notation: "compact",
});
const parts = eur.formatToParts(-0);
const small = usd.formatToParts(-2), big = usd.formatToParts(-4000);
parts.map(p => p.type).join()
    === "literal,integer,decimal,fraction,currency,literal"
  && parts[0].value === "(\u061c" && parts[5].value === ")"
  && eur.format(1) === "\u200e+\u061c1.00€"
  && small[0].value === "\u200f\u200e" && small[1].type === "minusSign"
  && big[0].value === "\u200e" && big[1].type === "minusSign"
  && big[2].value === "\u200f" && big[3].value === "4"
  && usd.format(-4000) === "\u200e-\u200f4\u00a0آلاف\u00a0US$";
