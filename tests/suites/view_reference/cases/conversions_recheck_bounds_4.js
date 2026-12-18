var a = new Int16Array(1);
var order = "";
var k = {
  toString: function() {
    order += "k";
    return "0";
  },
};
var v = {
  valueOf: function() {
    order += "v";
    return 7;
  },
};
a[k] = v;
order === "kv" && a[0] === 7;
