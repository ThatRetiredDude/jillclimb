const invoke = method();
const other = method();
const receiver = { invoke, other };
let seen = 0;
function callback(n) {
  if (this !== receiver || arguments.length !== 1) throw 1;
  if (callback.caller !== null) throw 2;
  if (Reflect.ownKeys(invoke).join() !== "length,name") throw 3;
  return this.other(
    (x, y) => x + y,
    {
      length: 2,
      get 0() {
        seen++;
        return n;
      },
      1: 1,
    },
  );
}
if (receiver.invoke(callback, 41) !== 42 || seen !== 1) throw 4;
const marker = {};
try {
  invoke(() => {
    throw marker;
  });
  throw 5;
} catch (e) {
  if (e !== marker) throw 6;
}
try {
  invoke(() => {
    throw 7;
  }, {
    get length() {
      throw marker;
    },
  });
  throw 8;
} catch (e) {
  if (e !== marker) throw 9;
}
try {
  invoke(
    {},
    {
      get length() {
        throw marker;
      },
    },
  );
  throw 10;
} catch (e) {
  if (!(e instanceof TypeError)) throw 11;
}
if (new invoke(() => marker) !== marker) throw 12;
try {
  new invoke(() => 42);
  throw 13;
} catch (e) {
  if (!(e instanceof TypeError)) throw 14;
}
// Both constructor checks precede any access to the argument list.
function C(n) {
  this.value = n;
  this.target = new.target;
}
class D {}
const instance = invoke(C, [7], D);
if (!(instance instanceof D) || instance.target !== D || instance.value !== 7)
  throw 15;
const bad = () => {};
for (const [callee, target] of [[bad, D], [C, bad]]) {
  try {
    invoke(callee, {
      get length() {
        throw marker;
      },
    }, target);
    throw 16;
  } catch (e) {
    if (!(e instanceof TypeError)) throw 17;
  }
}
true;
