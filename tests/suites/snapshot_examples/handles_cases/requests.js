const intrinsic = Promise;
globalThis.Promise = null;
let log = "";
const result = {
  get then() {
    log += "get ";
    return resolve => resolve("second ");
  },
};
const first = request();
const second = request();
first.catch(reason => {
  if (reason === result) log += "first";
});
second.then(value => {
  log += value;
});
result;
