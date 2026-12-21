import { drawWindow } from "./dom.js?v=BUILD";

let pointerTarget;
let clearPointer;
document.addEventListener("mousedown", event => {
  pointerTarget = event.composedPath()[0];
  clearTimeout(clearPointer);
  clearPointer = setTimeout(() => {
    pointerTarget = undefined;
  }, 0);
}, true);

export function createGuestWindow(stage, options) {
  const { element, root, busy, send, owns, browses, afterRestore, empty } =
    options;
  // Keep guest IDs, selectors, and form labels separate from the REPL.
  const shadow = stage.attachShadow({ mode: "open" });
  const sheet = document.createElement("link");
  sheet.rel = "stylesheet";
  sheet.href = "./window.css?v=BUILD";
  const mount = document.createElement("div");
  shadow.append(sheet, mount);
  let windowTurn;
  let afterEdit;
  const repeats = [];
  const textField =
    "textarea, input:not([type]), input[type=text], input[type=search], input[type=number]";

  function dispatch(source, target) {
    if (mount.inert || !mount.contains(target)) return;
    const control = target.closest("button, [data-window-action]") ?? target;
    if (busy()) {
      if (
        busy() === "run" && control === windowTurn
        && control.matches("button[data-window-instance]")
      ) repeats.push(target);
      return;
    }
    windowTurn = control;
    if (control.matches(textField) && source.startsWith("ui.click(")) {
      // Clicking to move the caret can also run an ancestor's handler. Keep
      // the draft until blur unless the handler replaces the field or value.
      const { value, defaultValue, selectionStart, selectionEnd } = control;
      afterEdit = () => {
        const next = mounted(control);
        if (!next || next.type !== control.type) return;
        if (keepFocus()) next.focus({ preventScroll: true });
        if (next.defaultValue !== defaultValue) return;
        if (value !== defaultValue) {
          next.value = value;
          edited = next;
          deferred.add(next);
        }
        if (selectionStart !== null)
          next.setSelectionRange(selectionStart, selectionEnd);
      };
    }
    // A textarea's textContent is its previous value, not the field name.
    const label = control.ariaLabel || (control.onchange
      ? control.labels?.[0]?.innerText || control.placeholder
        || control.localName
      : control.textContent);
    const action = label.replace(/\s+/g, " ").trim().slice(0, 100);
    send({ type: "run", source, action });
  }

  // A commit can move a keyed control or replace it with an identical one.
  // Never resolve a new renderer's controls by action index or button text.
  function mounted(control) {
    if (control.isConnected && (mount.contains(control) || owns(control)))
      return control;
    const { windowInstance, windowAction } = control.dataset;
    if (windowInstance)
      return mount.querySelector(`[data-window-instance="${windowInstance}"]`);
    if (windowAction !== undefined) {
      const old = mount.querySelector(`[data-window-action="${windowAction}"]`);
      if (old?.isEqualNode(control)) return old;
    }
  }

  // A press on a child must still reach that child, not just its button.
  // Resolve the target after the redraw so we use the current handler.
  function activate(control, target) {
    const next = mounted(target);
    if (!control.contains(next)) return;
    if (next instanceof HTMLElement) next.click();
    else next.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  }

  let edited;
  const deferred = new WeakSet();
  let point;
  let restoring = false;
  const drafts = new WeakMap();
  const local = el =>
    !!el && (mount.contains(el)
      || owns(el.getRootNode().host ?? el));
  const keepFocus = () =>
    document.activeElement === stage
    || document.activeElement === document.body;

  mount.addEventListener("input", event => {
    edited = event.target;
  });
  function dirtyField() {
    const f = edited;
    if (
      f?.onchange && mount.contains(f) && f.matches(textField)
      && f.value !== f.defaultValue
    ) return f;
  }

  // Moving to another REPL should leave the unfinished field in place.
  // Native change on blur arrives before focusout knows the destination.
  let change;
  function commit(field) {
    if (!busy() && field === dirtyField())
      field.dispatchEvent(new Event("change"));
  }
  mount.addEventListener("change", event => {
    const f = event.target;
    if (!event.isTrusted) return;
    // Refocusing an uncommitted draft resets the browser's blur baseline.
    // Undoing that draft hasn't changed the value the guest last saw.
    if (deferred.delete(f) && f.value === f.defaultValue) {
      event.stopPropagation();
      return;
    }
    if (f !== dirtyField()) return;
    event.stopPropagation();
    clearTimeout(change);
    change = setTimeout(() => commit(f), 0);
  }, true);
  mount.addEventListener("focusout", ({ target, relatedTarget }) => {
    if (dirtyField() !== target) return;
    clearTimeout(change);
    const next = relatedTarget ?? pointerTarget;
    if (
      (next && (!local(next) || browses(next)))
      || busy() || !stage.getClientRects().length
    ) {
      deferred.add(target);
      return;
    }
    if (mount.contains(relatedTarget))
      afterEdit = () => {
        if (keepFocus()) mounted(relatedTarget)?.focus();
      };
    commit(target);
  });
  function focused(event) {
    const field = dirtyField(), next = event.composedPath()[0];
    if (field && next !== field && local(next) && !browses(next)) {
      if (!busy() && mount.contains(next))
        afterEdit = () => {
          if (keepFocus()) mounted(next)?.focus();
        };
      commit(field);
    }
  }

  // Defer a same-window click until the field is saved. The update can
  // remount the click target or turn a Run submitter into Stop.
  function finishEdit(event) {
    const field = dirtyField();
    if (!field || busy() || event.button !== 0) return;
    const target = event.composedPath()[0];
    if (!local(target)) return;
    let control = target.closest("button, label, [data-window-action]");
    if (control?.localName === "label") control = control.control ?? control;
    if (browses(control ?? target)) {
      if (event.type === "mousedown" && !target.matches("[type=\"range\"]"))
        event.preventDefault();
      return;
    }
    if (!control || control === field || control.matches(":disabled")) return;
    event.preventDefault();
    if (event.type !== "click") return;
    event.stopPropagation();
    afterEdit = afterRestore?.(control);
    restoring = !!afterEdit;
    if (!afterEdit) {
      const hit = target.closest("[data-window-instance]");
      afterEdit = () => {
        const next = mounted(control);
        if (!next?.getClientRects().length || next.matches(":disabled")) return;
        if (keepFocus()) next.focus({ preventScroll: true });
        activate(next, control.contains(hit) ? hit : control);
      };
    }
    commit(field);
  }
  let listeners;
  function listen(scope = root) {
    listeners?.abort();
    listeners = new AbortController();
    const { signal } = listeners;
    scope.addEventListener("focusin", focused, { signal });
    for (const type of ["click", "mousedown"])
      scope.addEventListener(type, finishEdit, { capture: true, signal });
  }
  listen();

  function render(step, interactive = true) {
    if (point) {
      const f = dirtyField();
      if (f && !windowTurn && f.dataset.windowInstance)
        drafts.set(point, { id: f.dataset.windowInstance, value: f.value });
      else drafts.delete(point);
    }
    point = step;
    edited = undefined;
    mount.inert = !interactive;
    try {
      const view = step && drawWindow(step.view ?? "null", dispatch);
      mount.replaceChildren(
        view
          ?? element(
            "span",
            "empty",
            step && step.view == null ? "No window saved at this step" : empty,
          ),
      );
      const draft = step && drafts.get(step);
      if (draft) {
        edited = mount.querySelector(
          "[data-window-instance=\"" + draft.id + "\"]",
        );
        if (edited) {
          edited.value = draft.value;
          deferred.add(edited);
        }
      }
    } catch {
      mount.replaceChildren(
        element(
          "span",
          "error",
          "cannot display this window · check Window API",
        ),
      );
    }
    // A centered page may have more padding than the pane is tall.
    const style = mount.firstElementChild?.style;
    mount.classList.toggle(
      "center-page",
      style?.minHeight === "100%" && style.alignContent === "center",
    );
  }

  function setBusy() {
    const repeating = busy() === "run" && mount.contains(windowTurn)
      && windowTurn.matches("button[data-window-instance]");
    stage.inert = !!busy() && !repeating;
    if (repeating) {
      for (let node = windowTurn; node !== mount; node = node.parentElement)
        for (const sibling of node.parentElement.children)
          if (sibling !== node) sibling.inert = true;
    }
  }

  function complete(turn) {
    const committed = turn && !turn.output?.diagnostic;
    const follow = committed && afterEdit;
    const repeat = committed && repeats.length && mounted(windowTurn);
    if (
      !repeat || !repeat.isEqualNode(windowTurn)
      || !repeat.getClientRects().length || repeat.matches(":disabled")
    ) repeats.length = 0;
    if (
      !follow && windowTurn && keepFocus()
      && (!windowTurn.matches(textField)
        || turn?.source.startsWith("ui.click("))
    ) {
      const control =
        windowTurn.matches("[data-window-action], [data-window-instance]")
          ? mounted(windowTurn)
          : null;
      (control ?? stage).focus({ preventScroll: true });
    }
    afterEdit = windowTurn = null;
    restoring = false;
    if (follow) follow();
    else if (repeats.length) {
      activate(repeat, repeats.shift());
      if (!busy()) repeats.length = 0;
    }
  }

  return {
    listen,
    dirtyField,
    render,
    setBusy,
    complete,
    get restoring() {
      return restoring;
    },
    get target() {
      return windowTurn;
    },
  };
}
