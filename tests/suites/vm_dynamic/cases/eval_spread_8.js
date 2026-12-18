function f() {
  eval(...["var q=7"]);
  return q === 7 && delete q;
}
f();
