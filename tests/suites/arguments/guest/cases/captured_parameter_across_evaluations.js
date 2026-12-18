var args;
function make(x) {
  args = arguments;
  return () => x;
}
var get = make(1);
args.callee === make;
