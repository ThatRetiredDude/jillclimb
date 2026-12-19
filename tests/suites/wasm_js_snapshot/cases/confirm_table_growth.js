let rejected = false;
try {
  table.grow(1, {});
} catch (error) {
  rejected = error === null;
}
const token = {};
// Conversion can change the length the outer grow must return.
const delta = {
  valueOf() {
    table.grow(1, null);
    return 1;
  },
};
rejected && table.grow(delta, token) === 2 && table.get(2) === token;
