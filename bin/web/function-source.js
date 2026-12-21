const inspectors = new WeakMap();
const newline = /\r\n|[\r\n\u2028\u2029]/g;
const lineAt = (text, offset) =>
  1 + (text.slice(0, offset).match(newline)?.length ?? 0);

// Split the highlighted tokens across physical lines. Keep the original
// terminators in the text so selection and copy preserve the authored source.
function gutter(code, first, el) {
  let row;
  const tokens = [...code.childNodes];
  code.replaceChildren();
  const parts = /[^\r\n\u2028\u2029]*(\r\n|[\r\n\u2028\u2029]|$)/g;
  for (const token of tokens) {
    for (const [part, end] of token.textContent.matchAll(parts)) {
      if (!part) continue;
      if (!row) {
        row = el("span", "source-line");
        row.dataset.line = first++;
        code.append(row);
      }
      row.append(token.className ? el("span", token.className, part) : part);
      if (end) row = null;
    }
  }
  code.style.setProperty("--line-width", String(first - 1).length + 2 + "ch");
}

// The outline describes JSX in the definition, even a conditional arm which
// isn't mounted. Only literal labels can be read without running the guest.
function tags(program, source, start, end) {
  const found = [], pending = [{ node: program, depth: 0 }];
  while (pending.length) {
    let { node, depth } = pending.pop();
    if (node.end <= start || node.start >= end) continue;
    if (
      node.start >= start && node.end <= end
      && (node.type === "JSXElement" || node.type === "JSXFragment")
    ) {
      const { name, attributes } = node.openingElement ?? {};
      const label =
        attributes?.find(a =>
          a.name?.name === "aria-label" && a.value?.type === "Literal"
        )?.value.value ?? (node.children.every(c => c.type === "JSXText")
          ? node.children.map(c => c.value).join("")
          : "");
      found.push({
        tag: "<" + (name ? source.slice(name.start, name.end) : "") + ">",
        caption: label.replace(/\s+/g, " ").trim(),
        from: node.loc.start.line,
        to: node.loc.end.line,
        offset: node.start,
        closing: (node.closingElement ?? node.closingFragment)?.start,
        depth,
      });
      depth++;
    }
    for (const child of Object.values(node))
      if (child && (Array.isArray(child) || child.type))
        pending.push({ node: child, depth });
  }
  return found.sort((a, b) => a.offset - b.offset);
}

// The vertical outline becomes a horizontal strip when a pane narrows.
const followFocus = new ResizeObserver(entries => {
  for (const { target } of entries) {
    if (!target.isConnected) followFocus.unobserve(target);
    else if (target.contains(document.activeElement))
      document.activeElement.scrollIntoView({
        block: "nearest",
        inline: "nearest",
      });
  }
});

async function outline(body, code, { point, start, end }, el) {
  if (point.source.length > 65536 || !code.textContent.includes("<")) return;
  let tree;
  try {
    const { parseScript } = await import("./meriyah.min.mjs?v=BUILD");
    if (!code.isConnected) return;
    tree = parseScript(point.source, {
      next: true,
      webcompat: true,
      jsx: true,
      loc: true,
      ranges: true,
    });
  } catch {
    // Source stays readable offline or when the parser doesn't know a syntax.
    return;
  }
  const nav = el("nav", "source-outline");
  nav.ariaLabel = "JSX outline";
  const entries = tags(tree, point.source, start, end);
  if (!entries.length) return;
  const leaves = document.createTreeWalker(code, NodeFilter.SHOW_TEXT);
  const tokens = new Map();
  let position = start;
  for (let leaf; (leaf = leaves.nextNode()); position += leaf.length)
    if (leaf.parentElement.matches(".tag"))
      tokens.set(position, leaf.parentElement);
  for (const { tag, caption, depth, from, to, offset, closing } of entries) {
    const button = el("button");
    button.append(el("span", "tag", tag));
    if (caption) button.append(" ", caption);
    button.title = button.textContent;
    button.style.setProperty("--depth", Math.min(depth, 8));
    button.onclick = () => {
      for (const peer of nav.children)
        peer.ariaCurrent = peer === button ? "location" : null;
      for (const [index, token] of tokens)
        token.classList.toggle(
          "matched-tag",
          index === offset || index === closing,
        );
      for (const row of code.children)
        row.classList.toggle(
          "selected",
          from <= row.dataset.line && row.dataset.line <= to,
        );
      (tokens.get(offset) ?? code.querySelector(".selected"))
        ?.scrollIntoView({ block: "nearest" });
    };
    nav.append(button);
  }
  nav.onkeydown = event => {
    if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey)
      return;
    const { key, target } = event;
    let next;
    if (key === "Home") next = nav.firstChild;
    if (key === "End") next = nav.lastChild;
    if (key === "ArrowLeft" || key === "ArrowUp") next = target.previousSibling;
    if (key === "ArrowRight" || key === "ArrowDown") next = target.nextSibling;
    if (!next) return;
    event.preventDefault();
    next.focus();
    next.click();
  };
  body.prepend(nav);
  followFocus.observe(nav);
}

// Keep the reader separate from the rows. Stepping updates the definition of
// an open binding without resetting focus, scroll or selection on each turn.
export function sourceInspector(panel, options) {
  const existing = inspectors.get(panel.firstChild);
  if (existing) return existing;
  const { element, highlight, branchName, number, color } = options;
  const list = element("div");
  panel.replaceChildren(list);
  const inline = panel.role === "tabpanel";
  let sheet, bindings, key, last, top;

  function createSheet() {
    const template = document.getElementById("function-source");
    sheet = template.content.firstElementChild.cloneNode(true);
    if (inline) panel.append(sheet);
    else {
      // On a phone the console and inspector take turns being visible.
      document.body.append(sheet);
      sheet.setAttribute("closedby", "any");
    }
    sheet.onclose = () => {
      if (sheet.open) return;
      list.hidden = false;
      sheet.remove();
      if (
        !inline && list.isConnected && bindings.has(key)
        && !list.getClientRects().length
      )
        options.reveal();
      panel.scrollTop = top;
      const trigger = bindings.get(key)?.trigger;
      trigger?.focus({ preventScroll: true });
      trigger?.scrollIntoView({ block: "nearest", inline: "nearest" });
      sheet = last = key = undefined;
    };
    sheet.querySelector(".source-close").onclick = () => sheet.close();
    if (inline)
      sheet.onkeydown = event => {
        if (event.key === "Escape") {
          event.preventDefault();
          sheet.close();
        }
      };
  }

  function render(definition) {
    const { point, label, start, end, ambiguous } = definition;
    if (
      point === last?.point && label === last.label
      && start === last.start && end === last.end
      && ambiguous === last.ambiguous
    ) return;
    last = definition;
    sheet.ariaLabel = "Source for " + label;
    sheet.style.setProperty(
      "--definition-color",
      ambiguous ? "var(--purple)" : color(point.branch),
    );
    const name = sheet.querySelector("h2");
    name.title = name.textContent = label;
    name.nextElementSibling.hidden = !!ambiguous;
    name.nextElementSibling.textContent = "Defined at "
      + branchName(point.branch) + " · "
      + number(point.depth);

    const text = point.source.slice(start, end);
    const code = highlight(text), pre = sheet.querySelector("pre");
    pre.replaceChildren(code);
    pre.scrollTop = 0;
    sheet.querySelector("nav")?.remove();
    if (text.length <= 8192) {
      code.normalize();
      gutter(code, lineAt(point.source, start), element);
      outline(pre.parentElement, code, definition, element);
    }
    const copy = sheet.querySelector(".source-copy"), status = copy.firstChild;
    status.textContent = "Copy";
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(text);
        if (code.isConnected) status.textContent = "Copied";
      } catch {
        if (!code.isConnected) return;
        pre.focus();
        window.getSelection().selectAllChildren(code);
        status.textContent = "Selected for copy";
      }
    };
  }

  function update(definitions) {
    bindings = definitions;
    for (const [id, { trigger, label }] of bindings) {
      trigger.classList.add("source-binding");
      trigger.ariaHasPopup = "dialog";
      trigger.ariaLabel = "View source for " + label;
      trigger.ariaDescription = trigger.lastChild.textContent;
      trigger.onclick = () => {
        if (!sheet) createSheet();
        key = id;
        top = panel.scrollTop;
        render(bindings.get(id));
        if (inline) {
          sheet.show();
          list.hidden = true;
          panel.scrollTop = 0;
        } else sheet.showModal();
      };
    }
    if (sheet?.open) {
      if (bindings.has(key)) render(bindings.get(key));
      else {
        key = undefined;
        sheet.close();
      }
    }
  }
  const inspector = { list, update };
  inspectors.set(list, inspector);
  return inspector;
}
