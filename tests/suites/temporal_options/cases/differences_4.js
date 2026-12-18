const ym = new Temporal.PlainYearMonth(2001, 1);
const end = new Temporal.PlainYearMonth(2002, 2);
ym.until(end).years === 1 && ym.until(end).months === 1
  && ym.since(end, { largestUnit: "months" }).months === -13;
