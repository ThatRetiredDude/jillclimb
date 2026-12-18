var fmt = Intl.NumberFormat("en-u-nu-mathbold", { notation: "scientific" });
var parts = fmt.formatToParts(1e-10);
parts[3].type === "exponentInteger" && parts[3].value === "𝟏𝟎"
  && fmt.formatRange(1e-10, "0.0000000001") === "~𝟏E-𝟏𝟎";
