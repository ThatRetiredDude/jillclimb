var reads = 0;
var proto = {
  toString: function() {
    return "a";
  },
};
Object.defineProperty(proto, Symbol.match, {
  get: function() {
    if (++reads > 1) throw 1;
  },
});
var pattern = Object.create(proto);
var first = "aba".search(pattern);
var searches = reads;
var matched = "aba".match(pattern);
var other = {
  source: "z",
  toString: function() {
    return "a";
  },
};
other[Symbol.match] = true;
first === 0 && searches === 0 && reads === 1
  && matched[0] === "a" && "aba".search(other) === 0;
