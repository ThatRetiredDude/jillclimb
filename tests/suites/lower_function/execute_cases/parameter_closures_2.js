let y = 9;
function f(get = () => y) {
  var y = 3;
  return 10 * get() + y;
}
f();
