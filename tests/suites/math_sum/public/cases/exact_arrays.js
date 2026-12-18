let s = Math.sumPrecise, big = 1e308;
s([-1]) === -1 && s([big, 1, -big]) === 1
  && s([big, big, -big, -big, 5e-324]) === 5e-324
  && 1 / s([]) === -Infinity && 1 / s([-0, -0]) === -Infinity
  && 1 / s([1, -1, -0]) === Infinity && s([big, big]) === Infinity;
