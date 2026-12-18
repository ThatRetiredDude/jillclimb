let result = "normal";
try {
  await import("./0.mjs");
} catch (error) {
  result = "error:" + error.name;
}
globalThis.finish();
console.log(result + "|" + globalThis.log);
