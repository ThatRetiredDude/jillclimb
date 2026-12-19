const value = 1048577.25;
const subject = { a: 2, "\0": 3, "\ud800": 4, "": 5 };
const list = [value, "a", 0, "\0", "\ud800", "", value];
let gets = 0;
Object.defineProperty(list, 2, {
  get() {
    ++gets;
    const name = JSON.stringify(value, [value]);
    subject[name] = 1;
    return name;
  },
});
