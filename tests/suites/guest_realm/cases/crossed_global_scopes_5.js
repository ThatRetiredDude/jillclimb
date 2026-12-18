var f = r.exec("(function(k){ return [n,k(),eval(\"n\")]; })");
var a = f(() => n);
a[0] === 5 && a[1] === 1 && a[2] === 5
  && Object.getPrototypeOf(a) === g.Array.prototype;
