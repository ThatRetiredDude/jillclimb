function check(error, text) {
  let descriptor = Object.getOwnPropertyDescriptor(error, "message");
  return Object.getPrototypeOf(error) === intrinsic.prototype
    && descriptor.value === text && !descriptor.enumerable
    && descriptor.writable && descriptor.configurable;
}
alias === first && first !== second && first !== third && second !== third
  && check(first, "for-of: parenthesize 'async' to use it as the loop target")
  && check(second, "loop target must be assignable")
  && check(third, "shorthand defaults belong in destructuring patterns");
