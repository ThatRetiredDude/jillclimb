// When space runs out, keep Main and Tiles in reach and put the very same
// fork buttons behind a disclosure. No second list of open REPLs to sync.
export function fitWorkspaceTabs(strip) {
  const forks = strip.querySelector("#workspace-tabs");
  const toggle = strip.querySelector("#fork-list-toggle");
  const tiles = strip.querySelector("#workspace-tiles");
  const list = toggle.parentElement;
  function expand(open) {
    toggle.ariaExpanded = String(open);
  }
  function fit() {
    const current = forks.querySelector("[aria-current=\"true\"]");
    const available = strip.getBoundingClientRect().right
      - list.getBoundingClientRect().left - tiles.getBoundingClientRect().width;
    let needed = 0;
    for (const tab of forks.children)
      needed += tab.getBoundingClientRect().width;
    const compact = needed > available && needed > 0;
    const focused = document.activeElement;
    if (!compact) expand(false);
    else if (toggle.hidden && forks.contains(focused)) expand(true);
    toggle.hidden = !compact;
    toggle.ariaCurrent = compact && current ? "true" : null;
    toggle.style.setProperty(
      "--track-color",
      current?.style.getPropertyValue("--track-color") ?? "",
    );
    const name = current?.textContent ?? "Forks";
    if (toggle.textContent !== name) toggle.textContent = name;
    if (!compact && focused === toggle)
      (current ?? forks.firstElementChild
        ?? strip.querySelector("#workspace-main")).focus();
  }
  toggle.onclick = () => expand(toggle.ariaExpanded !== "true");
  forks.addEventListener("click", () => {
    if (!toggle.hidden && forks.contains(document.activeElement))
      toggle.focus();
    expand(false);
  });
  list.addEventListener("keydown", e => {
    if (e.key !== "Escape" || toggle.ariaExpanded !== "true") return;
    toggle.focus();
    expand(false);
    e.stopPropagation();
  });
  function dismiss(e) {
    if (toggle.ariaExpanded === "true" && !list.contains(e.target))
      expand(false);
  }
  document.addEventListener("pointerdown", dismiss);
  document.addEventListener("focusin", dismiss);
  const sizes = new ResizeObserver(fit);
  sizes.observe(strip);
  sizes.observe(tiles);
  new MutationObserver(fit).observe(forks, {
    childList: true,
    subtree: true,
    attributeFilter: ["aria-current"],
  });
}
