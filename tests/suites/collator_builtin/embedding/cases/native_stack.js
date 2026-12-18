let n = 64;
const cmp = Intl.Collator("en-u-kn").compare;
const a = {
  toString() {
    if (--n > 0 && cmp(a, 10) >= 0) throw "order";
    return "2";
  },
};
cmp(a, 10) < 0 && n === 0;
