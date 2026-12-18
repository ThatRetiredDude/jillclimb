var a = new Int8Array(0);
Int8Array.prototype[0] = 19;
Int8Array.prototype.NaN = 23;
a[0] === undefined && a[NaN] === undefined;
