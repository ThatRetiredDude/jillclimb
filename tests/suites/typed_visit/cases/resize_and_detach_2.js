var a = new Uint8Array([3, 1]);
var detached = false;
var i = a.findIndex(function(v) {
  if (v === 3) a.buffer.transfer();
  return v === undefined;
});
try {
  a.every(function() {
    return true;
  });
} catch (e) {
  detached = e instanceof TypeError;
}
i === 1 && detached;
