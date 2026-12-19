void function(x) {};
void async function(x) {};
void function*(x) {};
void async function*(x) {};
void (x => x);
void (async x => x);
void ({
  m() {},
  strict() {
    "use strict";
  },
  *g() {},
  async a() {},
  async *b() {},
});
void class {
  constructor(x) {}
  field = 0;
};
void class extends Object {
  constructor(x) {
    super(x);
  }
};
