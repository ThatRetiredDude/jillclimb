const units = Intl.supportedValuesOf("unit");
const other = Intl.supportedValuesOf("unit");
units[1] = "replaced";
units !== other && units.length === 45
  && units[0] === "acre" && units[44] === "year" && other[1] === "bit";
