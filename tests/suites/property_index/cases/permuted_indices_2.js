let sum = 0;
while (i > 0) {
  --i;
  sum += a[i];
}
Object.defineProperty(a, "17", { configurable: false });
a.length = 10;
a[18] = 23;
sum === 8192 * 8191 / 2 && a.length === 19 && a[18] === 23
  && a[8191] === undefined && a[17] !== undefined;
