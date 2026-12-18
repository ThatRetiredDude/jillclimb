var format = Intl.DateTimeFormat("en", { year: "numeric" }).format;
var count = 0;
var item = {
  valueOf() {
    count++;
    if (count < 300) format(item);
    return 0;
  },
};
var result;
try {
  result = format(item);
} catch (err) {
  count = -1;
}
result === "1970" && count === 300;
