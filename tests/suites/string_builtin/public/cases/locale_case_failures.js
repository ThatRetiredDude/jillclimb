var caught = 0;
var marker = {};
var bad = {
  toString: function() {
    throw marker;
  },
};
try {
  "i".toLocaleUpperCase(["tr", bad]);
} catch (e) {
  if (e === marker) caught++;
}
try {
  "i".toLocaleUpperCase(["tr", "tr--TR", bad]);
} catch (e) {
  if (e instanceof RangeError) caught++;
}
try {
  "i".toLocaleLowerCase([undefined, bad]);
} catch (e) {
  if (e instanceof TypeError) caught++;
}
try {
  String.prototype.toLocaleLowerCase.call(Symbol("s"), [bad]);
} catch (e) {
  if (e instanceof TypeError) caught++;
}
caught === 4 && "i".toUpperCase([bad]) === "I";
