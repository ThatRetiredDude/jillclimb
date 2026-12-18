const input = new Float64Array(1024).fill(7);
input[0] = NaN;
input[1] = 0;
input[1023] = -0;
function sorted(a) {
  return Object.is(a[0], -0) && Object.is(a[1], 0)
    && a[2] === 7 && a[1022] === 7 && Number.isNaN(a[1023]);
}
