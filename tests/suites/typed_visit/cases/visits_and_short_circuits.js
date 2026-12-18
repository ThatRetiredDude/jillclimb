var a = new Float64Array([2, 3, 4]);
var receiver = {}, seen = "";
var r = a.forEach(function(x, i, view) {
  if (view !== a || this !== receiver) throw 8;
  seen += i + ":" + x + ";";
  if (!i) view[1] = 7;
}, receiver);
seen === "0:2;1:7;2:4;" && r === undefined;
