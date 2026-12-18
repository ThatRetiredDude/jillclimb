var a = {
  valueOf: function() {
    throw 42;
  },
};
!Number.isFinite(a) && !Number.isNaN(a) && !Number.isInteger(a)
  && !Number.isSafeInteger(a);
