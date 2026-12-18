trace += "M";
export let then = resolve => resolve(1);
Promise.resolve().then(() => {
  trace += "A";
  then = resolve => {
    trace += "T";
    resolve(2);
  };
});
