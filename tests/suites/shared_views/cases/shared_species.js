var input = new Uint8Array(a), output = new Uint8Array(c), owner = {};
input.set([1, 2, 3, 4], 6);
output.fill(9);
var independent = a.slice(7, 10);
a.constructor = owner;
owner[Symbol.species] = function() {
  return b;
};
var rejected = false;
try {
  a.slice(7, 7);
} catch (e) {
  rejected = e instanceof TypeError;
}
owner[Symbol.species] = function() {
  return c;
};
var result = a.slice(7, 10);
input[7] = 99;
rejected && result === c && new Uint8Array(independent).toHex() === "020304"
  && output.subarray(0, 5).toHex() === "0203040909";
