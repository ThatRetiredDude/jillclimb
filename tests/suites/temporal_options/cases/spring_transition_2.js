const first = ny(10, 0, 0);
const next = ny(11, 0, 0);
first.until(next).hours === 23
  && first.until(next, { largestUnit: "day" }).days === 1;
