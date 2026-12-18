var b = new ArrayBuffer(3), log = "";
var first = {
  valueOf: function() {
    log += "i";
    b.transfer();
    return 0;
  },
};
var end = {
  valueOf: function() {
    log += "e";
    return 0;
  },
};
try {
  b.sliceToImmutable(first, end);
} catch (e) {
  if (e instanceof TypeError) log += "d";
}
try {
  b.sliceToImmutable(first, end);
} catch (e) {
  if (e instanceof TypeError) log += "d";
}
log === "iedd";
