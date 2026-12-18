var C = Intl.DateTimeFormat, N = Intl.NumberFormat;
var a = Object.create(C.prototype), b = Object.create(N.prototype);
var d = C.call(a, "en", { year: "numeric" });
var key = Object.getOwnPropertySymbols(d)[0], fn = d.format;
Intl = {};
