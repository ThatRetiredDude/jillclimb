let f = s => s;
let g = () => f`x`;
let a = g();
let b = g();
a === b && a.raw === b.raw && a !== f`x`;
