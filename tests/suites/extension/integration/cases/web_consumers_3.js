var calls = 0;
legacy.valueOf = function() {
  calls++;
  return 0;
};
legacy == null && null == legacy && legacy == undefined && undefined == legacy
  && calls === 0;
