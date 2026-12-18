try {
  throw "wrong";
} catch (e) {
  if (e !== "right") throw e;
}
