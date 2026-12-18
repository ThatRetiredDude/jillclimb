let trace = "";
async function mark(s) {
  await 0;
  trace += s;
}
function leaf() {
  trace += "unexpected";
}
mark("a");
Promise.resolve().then(() => {
  try {
    leaf();
  } catch (e) {
    if (e instanceof RangeError) trace += "b";
  }
});
mark("c");

function full() {
  return drain() === undefined;
}
trace === "";
