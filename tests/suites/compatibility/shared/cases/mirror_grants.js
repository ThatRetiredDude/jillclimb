// Only a fresh permission from the owner can retire the private view.
let blocked = false;
try {
  locked.transfer();
} catch (error) {
  blocked = error instanceof TypeError && view[0] === 42;
}
retire(locked);

// Extending one shared view leaves the second owner intact.
const longer = new Uint8Array(extend(clean.buffer, new SharedArrayBuffer(8)));
longer[2] = 7;
blocked && locked.detached && view.length === 0
  && longer.length === 8 && clean.length === 4 && clean[2] === 7
  && dirty[2] === 3 && sameView(longer.buffer);
