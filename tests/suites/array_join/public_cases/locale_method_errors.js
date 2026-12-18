const convert = Array.prototype.toLocaleString;
const mark = {};
const obj = {
  length: 2,
  get 1() {
    throw 1;
  },
};
function rejects(item) {
  obj[0] = item;
  try {
    convert.call(obj);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
const refused = rejects(Object.create(null)) && rejects({ toLocaleString: 0 })
  && rejects({
    get toLocaleString() {
      return {};
    },
  })
  && rejects({
    toLocaleString() {
      return Symbol();
    },
  });
obj[0] = {
  get toLocaleString() {
    throw mark;
  },
};
try {
  convert.call(obj);
  false;
} catch (e) {
  refused && e === mark;
}
