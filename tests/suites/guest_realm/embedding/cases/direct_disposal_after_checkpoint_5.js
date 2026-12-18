try {
  Array.isArray(lease);
  false;
} catch (e) {
  e instanceof TypeError;
}
