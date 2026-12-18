let next = 0, back = 128;
const token = {};
function C(i, t) {
  if (i !== back-- || t !== token || new.target !== Alt) throw i;
  this.n = i;
}
const Alt = C.bind(token, 99);
Reflect.defineProperty(Alt, "prototype", {
  get() {
    if (this !== Alt) throw 2;
    return ++next <= 128 ? Reflect.construct(C, [next, token], Alt) : token;
  },
});
let p = Reflect.construct(C, [0, token], Alt), walked = 0;
while (p !== token) {
  if (p.n !== walked++) throw 1;
  p = Reflect.getPrototypeOf(p);
}
back === -1 && walked === 129 && next === 129;
