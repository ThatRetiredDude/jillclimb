WScript.Echo();
print(undefined, null, [1, 2], "x\0y");
console.log("before", {
  valueOf: function() {
    return 1;
  },
  toString: function() {
    print("nested");
    return "end";
  },
});
try {
  print("prefix", {
    toString: function() {
      throw 42;
    },
  });
} catch (n) {
  WScript.Echo(n);
}
