function check(method, value, expected, after) {
  const d = new Date(NaN);
  const arg = {
    valueOf() {
      d.setTime(1);
      return value;
    },
  };
  return Object.is(d[method](arg), expected) && d.getTime() === after;
}
check("setUTCDate", 1, NaN, 1)
  && check("setUTCFullYear", 1970, 0, 0)
  && check("setYear", 70, 0, 0);
