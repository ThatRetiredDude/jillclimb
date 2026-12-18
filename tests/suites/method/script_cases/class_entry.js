let C = class Inner {
  f() {
    return Inner;
  }
};
let x = new C();
let n = 0;
try {
  C();
} catch (e) {
  if (e.name === "TypeError") n++;
}
try {
  new x.f();
} catch (e) {
  if (e.name === "TypeError") n++;
}
n === 2 && x.f() === C && C.name === "Inner";
