var a = new Float32Array([4, 2]), log = "";
var r = a.filter(function(x, i) {
  log += x;
  if (!i) a.buffer.transfer();
  return true;
});
log === "4undefined" && r.length === 2 && r[0] === 4 && Number.isNaN(r[1]);
