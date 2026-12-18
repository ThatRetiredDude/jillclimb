Number.prototype.toFixed.call(null, {
  valueOf: function() {
    throw 23;
  },
});
