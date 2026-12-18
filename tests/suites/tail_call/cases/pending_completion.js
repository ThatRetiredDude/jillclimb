"use strict";
function answer() {
  return 7;
}
function empty() {}
function Base() {
  this.n = 13;
  return answer();
}
class Derived extends Base {
  constructor() {
    super();
    return empty();
  }
}
class Invalid extends Base {
  constructor() {
    super();
    return answer();
  }
}
function* g() {
  return answer();
}
let rejected = false;
try {
  new Invalid();
} catch (e) {
  rejected = e instanceof TypeError;
}
let result = g().next();
rejected && result.done && result.value === 7 && (new Derived()).n === 13;
