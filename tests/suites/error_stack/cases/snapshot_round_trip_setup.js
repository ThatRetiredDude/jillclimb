const err = new Error(), alias = err;
const pair = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
err.stack = "before";
delete Error.prototype.stack;
