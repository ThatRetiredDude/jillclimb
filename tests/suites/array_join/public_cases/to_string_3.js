let a = [2];
a.join = null;
Object.prototype.toString = function() {
  return "wrong";
};
a[Symbol.toStringTag] = "Special";
a.toString() === "[object Special]";
