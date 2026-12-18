function recur() {
  try {
    return recur();
  } catch (e) {
    return 7;
  }
}
recur();
