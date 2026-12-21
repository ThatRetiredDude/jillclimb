// Up and Down recall local commands only at the edges of a multiline input.
export function replPrompt(input, { busy, depth, source, changed }) {
  let recallDraft = "", recalled = 0;
  function reset() {
    recalled = depth() + 1;
  }
  input.oninput = () => {
    reset();
    changed?.();
  };
  input.onkeydown = event => {
    if (
      event.isComposing || event.shiftKey || event.altKey || event.ctrlKey
      || event.metaKey || busy()
    ) return;
    if (event.key === "Enter") {
      event.preventDefault();
      input.form.requestSubmit();
    } else if (event.key === "ArrowUp" || event.key === "ArrowDown") {
      const index = depth();
      const older = event.key === "ArrowUp";
      const { value, selectionStart, selectionEnd } = input;
      if (
        selectionStart !== selectionEnd
        || (older
          ? value.slice(0, selectionStart).includes("\n")
          : value.slice(selectionEnd).includes("\n"))
      ) return;
      if (recalled > index) {
        if (!older) return;
        recallDraft = value;
      }
      event.preventDefault();
      recalled = Math.max(0, Math.min(index + 1, recalled + (older ? -1 : 1)));
      input.value = recalled > index ? recallDraft : source(recalled);
      changed?.();
      if (recalled <= index && input.value.includes("\n"))
        input.setSelectionRange(0, 0);
    }
  };

  function load(at) {
    recallDraft = input.value;
    input.value = source(recalled = at);
    changed?.();
    input.focus();
    input.setSelectionRange(0, 0);
    input.scrollTop = 0;
  }
  return { reset, load };
}
