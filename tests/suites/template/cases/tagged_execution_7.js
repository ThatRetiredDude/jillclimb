let f = s => s;
let a = f`x`;
a[0] = 0;
a.raw[0] = 1;
a.raw = 2;
a[0] === "x" && a.raw[0] === "x";
