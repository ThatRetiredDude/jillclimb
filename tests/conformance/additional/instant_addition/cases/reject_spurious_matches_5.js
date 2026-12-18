Temporal.Instant.prototype.add = function() {
  return {
    toString() {
      throw new RangeError();
    },
  };
};
