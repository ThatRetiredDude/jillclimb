export let then = r => r(11);
await 0;
Promise.resolve().then(() => {
  then = r => r(22);
});
globalThis.change = () => {
  then = r => r(33);
};
