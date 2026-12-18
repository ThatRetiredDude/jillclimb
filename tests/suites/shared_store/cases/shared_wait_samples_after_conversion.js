let order = "";
const i = {
  valueOf() {
    order += "i";
    return 1;
  },
};
const v = {
  valueOf() {
    order += "v";
    return 4294967295;
  },
};
const t = {
  valueOf() {
    order += "t";
    Atomics.store(wide, 0, -1n);
    return -Infinity;
  },
};
let first = Atomics.waitAsync(a, i, v, t);
let second = Atomics.waitAsync(wide, 0, 18446744073709551615n, -0);
let third = Atomics.waitAsync(a, 1, 0, 0);
let rejected = false;
try {
  Atomics.wait(a, i, v, t);
} catch (e) {
  rejected = e instanceof TypeError;
}
let count = Atomics.notify(a, 0, {
  valueOf() {
    order += "n";
    return Infinity;
  },
});
order === "ivtivtn" && rejected && !first.async && first.value === "timed-out"
  && !second.async && second.value === "timed-out"
  && !third.async && third.value === "not-equal" && count === 0;
