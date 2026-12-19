// Resume lazily with the original finite limit and both callback indices.
const idle = calls.length === 0;
const row = selected.next();
const end = selected.next().done && prefix.next().done;
idle && !row.done && row.value === 61 && end && calls.join() === "5,6";
