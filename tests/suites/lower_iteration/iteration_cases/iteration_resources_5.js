try {
  for (using x of it) { x = null; }
} catch (e) {
  e.name === "TypeError" ? log : 0;
}
