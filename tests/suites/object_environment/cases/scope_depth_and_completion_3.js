try {
  with (null);
  false;
} catch (e) {
  e instanceof TypeError;
}
