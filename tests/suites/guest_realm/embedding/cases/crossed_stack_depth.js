let other = create();
let step = 1;
other.step = 2;
function local(n) {
  return n === 0 ? 0 : foreign(n - 1) + step;
}
other.local = local;
let foreign = other.Function("n", "return local(n - 1) + step");
local(480) === 720;
