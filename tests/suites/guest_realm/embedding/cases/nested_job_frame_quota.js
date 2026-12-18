let result;
function leaf() {
  result = true;
}
Promise.resolve().then(() => {
  try {
    leaf();
  } catch (e) {
    if (e instanceof RangeError) result = false;
  }
});
drain();
result;
