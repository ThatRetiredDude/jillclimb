const implicit = other.eval("(class {})");
const explicit = other.eval("(class { constructor() {} })");
Object.getPrototypeOf(atLimit(implicit, true)) === RangeError.prototype
  && Object.getPrototypeOf(atLimit(explicit, true)) === RangeError.prototype
  && new implicit() instanceof implicit;
