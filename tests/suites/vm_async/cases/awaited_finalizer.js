var n = 0, token = {};
async function f() {
  try {
    await Promise.reject(token);
  } catch (e) {
    if (e === token) n = 1;
    return 3;
  } finally {
    n = n * 10 + await 2;
  }
}
f().then(v => n = n * 10 + v);
