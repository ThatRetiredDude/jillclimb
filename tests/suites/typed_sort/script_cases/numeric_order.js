var a = new Float64Array([NaN, 0, 10, -0, 2, NaN, -Infinity]);
a.constructor = null;
var b = a.toSorted();
b instanceof Float64Array && a.buffer !== b.buffer && Number.isNaN(a.at(0))
  && b.at(0) === -Infinity && Object.is(b.at(1), -0) && Object.is(b.at(2), 0)
  && b.at(3) === 2 && b.at(4) === 10 && Number.isNaN(b.at(5))
  && Number.isNaN(b.at(6));
