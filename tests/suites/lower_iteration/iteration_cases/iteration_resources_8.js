item[Symbol.dispose] = 0;
try {
  for (using x of it) log = 1;
} catch (e) {
  e.name === "TypeError" ? log : 0;
}
