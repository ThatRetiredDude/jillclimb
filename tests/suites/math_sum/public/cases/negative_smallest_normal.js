const normal = -2.2250738585072014e-308, tiny = Number.MIN_VALUE;
Math.sumPrecise([normal]) === normal
  && Math.sumPrecise([normal + tiny, -tiny]) === normal;
