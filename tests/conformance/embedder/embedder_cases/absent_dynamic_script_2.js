let caught = false;
try {
  await import("./other.js");
} catch (e) {
  caught = e instanceof TypeError;
}
if (!caught) throw new Error();
