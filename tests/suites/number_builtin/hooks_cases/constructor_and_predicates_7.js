var a = {
  valueOf: function() {
    return "0x2a";
  },
};
isFinite(a) && !isNaN(a);
