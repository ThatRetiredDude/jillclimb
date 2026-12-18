const alias = protect;
const saved = (buffer) => alias(buffer);
delete globalThis.protect;
