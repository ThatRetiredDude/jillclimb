let trace = "";
const marker = {},
  p = new Proxy([, 4, , 7], {
    has(t, k) {
      trace += "h" + k;
      if (k === "0") throw marker;
      return k in t;
    },
    get(t, k) {
      trace += "g" + k;
      return t[k];
    },
  });
try {
  Array.prototype.reduceRight.call(p, (acc, x, i, a) => {
    if (a !== p || acc !== 7 || x !== 4) throw 1;
    trace += "m" + i;
  });
} catch (e) {
  if (e === marker) trace += "x";
}
trace === "glengthh3g3h2h1g1m1h0x";
