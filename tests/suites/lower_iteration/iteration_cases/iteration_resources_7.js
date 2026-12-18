try {
  for (using it of it);
} catch (e) {
  e.name === "ReferenceError" && !step ? 1 : 0;
}
