const money = Intl.NumberFormat("en", { style: "currency", currency: "uSD" });
const other = new Intl.NumberFormat("en");
const show = money.format;
const parts = money.formatToParts("123.1");
const range = other.formatRangeToParts(2, 3);
show === money.format && show !== other.format
  && show("9007199254740993.250") === "$9,007,199,254,740,993.25"
  && money.resolvedOptions().currency === "USD"
  && parts[0].type === "currency" && parts[1].value === "123"
  && parts[3].value === "10" && range[0].source === "startRange"
  && range[1].source === "shared" && range[2].source === "endRange"
  && other.formatRange(0.99999, 1.00001) === "~1"
  && (0.255).toLocaleString("en", { style: "percent" }) === "26%";
