let other = create();
let target = Function.prototype.bind.call(other.Function(""), null);
let calls = 0;
Object.defineProperty(target, "prototype", {
  get() {
    if (this !== target) throw 1;
    calls++;
    return false;
  },
});
function Base() {
  this.target = new.target;
}
let obj = Reflect.construct(Base, [], target);
calls === 1 && obj.target === target
  && Object.getPrototypeOf(obj) === other.Object.prototype;
