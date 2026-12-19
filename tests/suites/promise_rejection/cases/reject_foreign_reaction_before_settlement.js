let value = 0, resolve;
const source = new Promise(r => {
  resolve = r;
});
const first = () => {
  value = 3;
};
const second = () => {
  value = 4;
};
