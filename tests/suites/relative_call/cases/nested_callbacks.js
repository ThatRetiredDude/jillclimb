const t = new Intl.RelativeTimeFormat("en");
let count = 120;
const x = {
  valueOf() {
    if (--count) t.format(x, "day");
    return 1;
  },
};
try {
  t.format(x, "day") === "in 1 day" && count === 0;
} catch (e) {
  false;
}
