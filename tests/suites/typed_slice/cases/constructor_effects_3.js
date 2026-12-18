var a = new Uint8Array([4, 8]);
var o = {};
a.constructor = o;
o[Symbol.species] = null;
var r = a.slice();
r.constructor === Uint8Array && r[1] === 8 && r.buffer !== a.buffer;
