let C = class {
  assign = v => (super.value = v);
  static assign = v => (super.value = v);
};
let a = new C(), b = new C(), setInstance = a.assign, setClass = C.assign;
