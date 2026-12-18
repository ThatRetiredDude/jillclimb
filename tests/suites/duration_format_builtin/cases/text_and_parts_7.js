const named = short.formatToParts({ hours: 1 });
named[1].type === "literal" && named[1].unit === "hour"
  && named[2].type === "unit" && named[2].value === "hr";
