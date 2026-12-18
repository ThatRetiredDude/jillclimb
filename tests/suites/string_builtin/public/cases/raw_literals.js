let errors = 0;
try {
  String.raw();
} catch (e) {
  if (e instanceof TypeError) errors++;
}
try {
  String.raw({});
} catch (e) {
  if (e instanceof TypeError) errors++;
}
const raw = Object.create({ length: 3.99, 2: null });
raw[0] = 7;
const template = Object.create({ raw });
const unused = {
  toString() {
    throw 1;
  },
};
errors === 2 && String.raw(template) === "7undefinednull"
  && String.raw(template, undefined) === "7undefinedundefinednull"
  && String.raw({ raw: [] }, unused) === "";
