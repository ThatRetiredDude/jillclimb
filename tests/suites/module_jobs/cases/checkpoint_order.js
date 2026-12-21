try {
  checkpoint();
} catch (reason) {
  order = reason;
}
order === "a";
