const ancestor = Object.create(null);
const receiver = Object.create(Object.create(ancestor));
const descriptor = { value: 17 };
let writes = 0;
const zipInput = {
  [Symbol.iterator]() {
    return this;
  },
  next() {
    return { done: false };
  },
};
let closes = 0;
const zip = Iterator.zip([zipInput, zipInput]);
