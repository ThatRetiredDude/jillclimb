JSON.stringify([NaN, Infinity, -Infinity, -0, 1e21, {
  toJSON() {
    return NaN;
  },
}])
  === "[null,null,null,0,1e+21,null]";
