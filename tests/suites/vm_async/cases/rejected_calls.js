var result = 0, token = {};
function fail() {
  throw token;
}
async function f(x = fail()) {
  throw x;
}
f().then(null, e => {
  if (e === token) result = 1;
});
f(2).then(null, e => result = result * 10 + e);
result;
