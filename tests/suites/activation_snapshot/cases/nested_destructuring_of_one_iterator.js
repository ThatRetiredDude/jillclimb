Object.defineProperty(it, "next", {
  get() {
    throw "stale";
  },
});
it.return = function() {
  log += "r";
  this.return = () => {
    log += "R";
    throw "outer";
  };
  throw "first";
};
true;
