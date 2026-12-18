log += "M";
export const result = await Atomics.waitAsync(view, 0, 0).value;
log += "R";
