print();
var a = {
  toString: function() {
    print(1);
    return " a ";
  },
  valueOf: function() {
    throw 0;
  },
};
var b = {
  toString: function() {
    print(2);
    return "b";
  },
};
print(a, b, undefined, [1, 2], "\uD800");
print("hidden", {
  toString: function() {
    throw 3;
  },
});
