let a = new Array(4);
a[1] = undefined;
a[2] = NaN;
Array.isArray(a) && a.includes(NaN) && a.includes(undefined, 3)
  && a.indexOf(NaN) === -1 && a.indexOf(undefined) === 1
  && a.lastIndexOf(undefined) === 1;
