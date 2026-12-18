var pattern = {};
Object.defineProperty(pattern, Symbol.match, {
  get: function() {
    throw 1;
  },
});
Object.defineProperty(pattern, Symbol.matchAll, {
  get: function() {
    throw 2;
  },
});
var result;
try {
  "".matchAll(pattern);
} catch (e) {
  result = e;
}
result === 1;
