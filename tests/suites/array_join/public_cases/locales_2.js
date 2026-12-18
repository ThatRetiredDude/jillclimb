let x = {
  toLocaleString: function() {
    return undefined;
  },
};
[null, x].toLocaleString() === ",undefined";
