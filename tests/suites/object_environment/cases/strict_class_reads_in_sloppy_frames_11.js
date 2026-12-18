with ({}) {
  class C {
    [typeof n]() {}
  }
  typeof C.prototype.undefined === "function";
}
