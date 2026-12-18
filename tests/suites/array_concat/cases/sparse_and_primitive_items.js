const a = [1];
a.length = 3;
const b = [7, 8];
b[Symbol.isConcatSpreadable] = false;
const t = a.concat(b, "xy", null, new Array(2));
t !== a && t.length === 8 && t[0] === 1 && !(1 in t) && !(2 in t)
  && t[3] === b && t[4] === "xy" && t[5] === null && !(7 in t);
