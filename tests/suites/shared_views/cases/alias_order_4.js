var narrow = new Uint8Array(a, 0, 2), wide = new Uint16Array(b, 0, 2);
narrow[0] = 8;
narrow[1] = 7;
wide.set(narrow);
var saved = wide[1];
narrow[1] = 7;
narrow.constructor = owner;
owner[Symbol.species] = function(n) {
  return wide;
};
narrow.slice() === wide && saved === 7 && wide[0] === 8 && wide[1] === 0;
