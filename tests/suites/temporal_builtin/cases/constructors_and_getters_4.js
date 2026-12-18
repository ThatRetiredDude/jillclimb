const ym = new Temporal.PlainYearMonth(0, 2, "gregory");
ym.era === "bce" && ym.eraYear === 1 && ym.daysInMonth === 29;
