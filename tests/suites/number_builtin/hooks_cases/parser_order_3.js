parseFloat({
  toString: function() {
    return -9007199254740993n;
  },
}) === -9007199254740992;
