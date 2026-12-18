let other = create();
function local(n) {
  return n === 0 || foreign(n - 1);
}
other.local = local;
let foreign = other.Function("n", "return n === 0 || local(n-1)");
local(6);
