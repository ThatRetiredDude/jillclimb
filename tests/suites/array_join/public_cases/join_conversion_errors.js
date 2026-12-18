let calls = 0;
const separator = {
  toString() {
    ++calls;
    return Symbol();
  },
};
function rejects(method, receiver) {
  if (typeof method !== "function") return false;
  try {
    method.call(receiver, separator);
  } catch (e) {
    return e instanceof TypeError;
  }
  return false;
}
rejects(Array.prototype.join, null)
  && rejects(Uint8Array.prototype.join, 1) && calls === 0
  && rejects(Array.prototype.join, []) && calls === 1;
