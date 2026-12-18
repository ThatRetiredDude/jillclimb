var d = Object.create(Intl.DateTimeFormat.prototype);
var n = new Intl.NumberFormat("en", { minimumFractionDigits: 2 });
var orig = n.format;
var a = Intl.DateTimeFormat.call(d, "en", { year: "numeric" });
var b = Intl.NumberFormat.call(n, "en", { minimumFractionDigits: 3 });
var key = Object.getOwnPropertySymbols(d)[0];
var desc = Object.getOwnPropertyDescriptor(d, key);
var twice;
try {
  Intl.DateTimeFormat.call(d);
} catch (err) {
  twice = err;
}
a === d && b === n && Object.getOwnPropertySymbols(n)[0] === key
  && key.description === "IntlLegacyConstructedSymbol"
  && Symbol.keyFor(key) === undefined
  && !desc.configurable && !desc.enumerable && !desc.writable
  && desc.value.format === d.format && d.resolvedOptions().year === "numeric"
  && d.format(0) === "1970" && n.format === orig && n.format(0) === "0.00"
  && n[key].format(0) === "0.000" && twice instanceof TypeError;
