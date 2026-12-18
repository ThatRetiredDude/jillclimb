var a = new Uint8Array(2), calls = 0;
Object.defineProperty(a, "constructor", {
  get: function() {
    throw 3;
  },
});
try {
  a.map(2);
} catch (e) {
  if (e instanceof TypeError) calls++;
}
try {
  a.filter(null);
} catch (e) {
  if (e instanceof TypeError) calls++;
}
try {
  a.filter(function() {
    throw 4;
  });
} catch (e) {
  if (e === 4) calls++;
}
try {
  a.map(function() {
    throw 5;
  });
} catch (e) {
  if (e === 3) calls++;
}
calls === 4;
