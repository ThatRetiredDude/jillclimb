// The private owner initializes one byte before the checkpoint.
const locked = new ArrayBuffer(4);
const view = new Uint8Array(locked);
protect(locked);
view[0] === 42 && !locked.detached;
