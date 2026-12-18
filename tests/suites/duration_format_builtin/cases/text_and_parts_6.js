const p = digital.formatToParts({ seconds: -1 });
p.length === 6 && p[0].type === "minusSign" && p[0].unit === "hour"
  && p[2].value === ":" && !("unit" in p[2]) && p[3].value === "00"
  && p[3].unit === "minute" && p[5].value === "01";
