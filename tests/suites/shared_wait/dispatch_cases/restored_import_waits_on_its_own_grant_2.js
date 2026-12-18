trace += "P";
await new Promise(resolve => {
  release = resolve;
});
trace += "W";
export const reply = await Atomics.waitAsync(view, 1, 0).value;
export const digit = Atomics.load(view, 1);
trace += "R";
