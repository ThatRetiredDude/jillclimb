var a = new Float64Array([1.5, 2.5, -3]), o = {};
a.constructor = o;
o[Symbol.species] = Uint8ClampedArray;
var b = a.map(x => x);
b[0] === 2 && b[1] === 2 && b[2] === 0;
