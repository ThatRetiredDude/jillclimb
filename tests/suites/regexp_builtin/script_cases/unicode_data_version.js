let rejected = false;
try {
  eval("var \u{2b81e}");
} catch (error) {
  rejected = error instanceof SyntaxError;
}
rejected && /^\p{ID_Start}$/u.test("\u{2b81d}")
  && !/^\p{ID_Start}$/u.test("\u{2b81e}")
  && /^\p{Assigned}$/u.test("\u20c1")
  && /^\p{Unassigned}$/v.test("\u0558")
  && "\u0558".normalize("NFKC") === "\u0558"
  && "\u0277".toUpperCase() === "\u0277";
