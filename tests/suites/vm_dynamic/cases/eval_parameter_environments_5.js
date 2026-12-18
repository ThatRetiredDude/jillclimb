function C() {
  return eval("()=>new.target");
}
let f = new C();
f() === C;
