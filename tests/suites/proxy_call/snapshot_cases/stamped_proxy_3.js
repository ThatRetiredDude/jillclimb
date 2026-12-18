try {
  result.item;
  throw 8;
} catch (e) {
  if (!(e instanceof TypeError)) throw 9;
}
Stamp.has(result) && !Stamp.has(raw) && Stamp.read(result) === peek
  && peek() === alt.proxy;
