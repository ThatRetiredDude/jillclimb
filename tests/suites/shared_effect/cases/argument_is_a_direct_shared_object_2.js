try {
  inspect(block);
  false;
} catch (e) {
  e instanceof TypeError;
}
