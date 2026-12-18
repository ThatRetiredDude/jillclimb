const parse = other.JSON.parse;
Object.getPrototypeOf(atLimit(parse, false)) === RangeError.prototype
  && Object.getPrototypeOf(atLimit(other.Array, true)) === RangeError.prototype
  && Object.getPrototypeOf(attempt(parse, false))
    === other.SyntaxError.prototype;
