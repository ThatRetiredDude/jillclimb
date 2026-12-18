var a = Uint8Array.fromHex("0201"), moved;
var r = a.sort(function(x, y) {
  moved = a.buffer.transfer();
  return x - y;
});
r === a && a.length === 0 && new Uint8Array(moved).toHex() === "0201";
