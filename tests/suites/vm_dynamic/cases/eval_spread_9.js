let failed = false;
try {
  eval("return", ...null);
} catch (e) {
  failed = e instanceof TypeError;
}
failed;
