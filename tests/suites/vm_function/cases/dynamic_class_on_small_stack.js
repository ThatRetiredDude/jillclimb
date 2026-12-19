let D = Function(`
  return class extends Object {
    k = 2;
    v = 3;
    constructor() { super(); }
    m() {
      const key = 1;
      super[key] = super.valueOf().v;
      super.answer = this[key];
    }
  };
`)();
let d = new D();
d.m();
let { k, ...rest } = d;
k + rest.answer;
