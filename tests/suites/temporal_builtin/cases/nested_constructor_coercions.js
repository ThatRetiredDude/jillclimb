let count = 256;
let obj = {
  valueOf: function() {
    if (count === 0) return 1;
    count -= 1;
    return new Temporal.PlainTime(obj).hour;
  },
};
new Temporal.PlainTime(obj).hour === 1 && count === 0;
