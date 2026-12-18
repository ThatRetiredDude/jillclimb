var b = new ArrayBuffer(2, { maxByteLength: 3 });
var a = new Uint8Array(b, 0, 2);
b.resize(1);
var n = 0;
try {
  a.some(function() {
    throw 7;
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
try {
  a.find.call([1], function() {
    return true;
  });
} catch (e) {
  if (e instanceof TypeError) n++;
}
n === 2;
