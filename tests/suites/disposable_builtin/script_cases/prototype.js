function Target() {}
const x = Reflect.construct(DisposableStack, [], Target);
x.constructor = null;
const moved = DisposableStack.prototype.move.call(x);
Object.getPrototypeOf(x) === Target.prototype
  && Object.getPrototypeOf(moved) === DisposableStack.prototype
  && !moved.disposed;
