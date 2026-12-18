try {
  args.callee;
  false;
} catch (e) {
  e instanceof TypeError;
}
