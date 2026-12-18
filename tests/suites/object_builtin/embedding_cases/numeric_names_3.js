let arr = [], fn = () => 42;
arr.__defineGetter__(234567, fn);
arr.length === 234568 && arr.__lookupGetter__(234567) === fn
  && arr[234567] === 42;
