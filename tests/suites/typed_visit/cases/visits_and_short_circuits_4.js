var a = new Uint8Array([1]);
var value = {};
var result;
try {
  a.forEach(function() {
    throw value;
  });
} catch (e) {
  result = e;
}
result === value;
