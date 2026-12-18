let result = f();
function f() {
  return 1;
}
function g() {
  return 3;
}
label: function f() {
  return g();
}
delete f ? 0 : result;
