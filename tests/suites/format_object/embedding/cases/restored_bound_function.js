var fmt = new Intl.NumberFormat("EN-us-u-nu-mathbold", {
  minimumFractionDigits: 2,
  maximumFractionDigits: 2,
  roundingMode: "halfEven",
});
var display = fmt.format;
var date = Intl.DateTimeFormat("en", { timeZone: "UTC" });
var saved = { f: display, g: date.format, x: Object(12345n) };
var regional = new Intl.NumberFormat("EN-in-u-nu-mathbold");
saved.regional = regional.format;
