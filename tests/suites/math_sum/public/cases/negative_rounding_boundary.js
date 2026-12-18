const x = -9007199254740992;
Math.sumPrecise([x, 1]) === -9007199254740991
  && Math.sumPrecise([x, -1]) === x
  && Math.sumPrecise([x, -1, -Number.MIN_VALUE]) === -9007199254740994;
