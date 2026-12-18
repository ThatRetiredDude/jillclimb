let count = 0;
const bad = {
  get type() {
    throw 1;
  },
  get style() {
    throw 2;
  },
};
try {
  Intl.ListFormat("bad_tag", bad);
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  new Intl.ListFormat(["en", "bad_tag"], bad);
} catch (e) {
  if (e instanceof RangeError) count++;
}
try {
  new Intl.ListFormat("en", 3);
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  new Intl.ListFormat("en", bad);
} catch (e) {
  if (e === 1) count++;
}
try {
  new Intl.ListFormat("en", { style: Symbol() });
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  new Intl.ListFormat("en", { type: { toString() {} } });
} catch (e) {
  if (e instanceof RangeError) count++;
}
const fake = Object.create(Intl.ListFormat.prototype);
const items = {
  get [Symbol.iterator]() {
    throw 3;
  },
};
try {
  fake.format(items);
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  fake.formatToParts(items);
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  fake.resolvedOptions();
} catch (e) {
  if (e instanceof TypeError) count++;
}
count === 9;
