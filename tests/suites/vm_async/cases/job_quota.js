var n = 0;
async function f() {
  try {
    n = await 7;
  } catch (e) {
    n = -1;
  }
}
f();
