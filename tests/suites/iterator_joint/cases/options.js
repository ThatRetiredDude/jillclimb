let log = "", errors = 0;
const source = {
  get [Symbol.iterator]() {
    log += "i";
    return function() {
      return [].values();
    };
  },
};
const options = {
  get mode() {
    log += "m";
    return "strict";
  },
  get padding() {
    throw 7;
  },
};
Iterator.zip(source, options);
for (const mode of [0, null, "other", {
  toString() {
    throw 8;
  },
}]) {
  try {
    Iterator.zip(source, { mode });
  } catch (e) {
    if (e instanceof TypeError) errors++;
  }
}
try {
  Iterator.zip(source, { mode: "longest", padding: null });
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  Iterator.zip(null, options);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  Iterator.zipKeyed({}, null);
} catch (e) {
  if (e instanceof TypeError) errors++;
}
log === "mi" && errors === 7 && Iterator.zip.length === 1
  && Iterator.zipKeyed.length === 1
  && Iterator.concat.length === 0;
