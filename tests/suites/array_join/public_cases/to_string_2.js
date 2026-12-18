let a = [2];
a.join = function() {
  return this === a && arguments.length === 0;
};
a.toString();
