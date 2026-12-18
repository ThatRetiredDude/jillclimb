var fmt = Intl.NumberFormat("en-u-nu-mathbold", {
  minimumFractionDigits: 100,
  style: "percent",
  useGrouping: false,
});
var inner = Intl.NumberFormat().format;
var depth = 0;
var item = {
  valueOf: function() {
    depth = depth + 1;
    if (depth < 350) return inner(item);
    return 1;
  },
};
var range = fmt.formatRange("1e308", "1.5e308");
range.length === 1651
  && range === fmt.format("1e308") + " – " + fmt.format("1.5e308")
  && inner(item) === "1" && depth === 350;
