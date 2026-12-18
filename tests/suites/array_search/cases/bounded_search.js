try {
  Array.prototype.indexOf.call({ length: 1000000 }, 7);
} catch (e) {
  true;
}
