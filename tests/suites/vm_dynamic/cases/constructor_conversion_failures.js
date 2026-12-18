let called = 0;
let body = {
  toString() {
    called++;
    return "0";
  },
};
let first = {
  toString() {
    throw 42;
  },
};
let caught = false;
try {
  Function(first, body);
} catch (e) {
  caught = e === 42;
}
try {
  Function(Symbol(), body);
} catch (e) {
  called += 20;
}
caught && called === 20;
