import {
  checkElement,
  maxDepth,
  maxNodes,
  maxView,
} from "./elements.js?v=BUILD";
import { trail } from "./trail.js?v=BUILD";

const unitless = new Set((
  "animationIterationCount aspectRatio borderImageOutset borderImageSlice borderImageWidth "
  + "columnCount columns flex flexGrow flexShrink fontWeight gridArea gridColumn gridColumnEnd "
  + "gridColumnStart gridRow gridRowEnd gridRowStart lineClamp lineHeight opacity order orphans "
  + "scale tabSize WebkitLineClamp widows zIndex zoom"
).split(" "));

function style(node, styles) {
  for (const [name, value] of Object.entries(styles)) {
    if (value == null || typeof value === "boolean") continue;
    const custom = name.startsWith("--");
    const property = custom
      ? name
      : name.replace(/[A-Z]/g, "-$&").replace(/^ms-/, "-ms-").toLowerCase();
    const px = typeof value === "number" && value !== 0 && !custom
      && !unitless.has(name);
    node.style.setProperty(property, px ? value + "px" : String(value));
  }
}

function apply(node, props) {
  for (const [key, value] of Object.entries(props)) {
    if (key === "style") style(node, value);
    else if (key === "className") node.setAttribute("class", value);
    else if (key === "htmlFor") node.setAttribute("for", value);
    else if (typeof value === "boolean" && !key.includes("-"))
      node.toggleAttribute(key, value);
    else node.setAttribute(key, value);
  }
  // A select only knows its options after all children have been inserted.
  if (props.value != null) {
    if (node.localName === "select") node.value = props.value;
    if (node.localName === "textarea") node.defaultValue = props.value;
  }
}

// The view is untrusted JSON, even when it came from a local checkpoint.
// Only create known nodes, text and individual attributes, never markup.
export function drawWindow(source, dispatch) {
  if (source.length > maxView) throw new RangeError("window is too large");
  let remaining = maxNodes;
  const instances = new Set();
  function draw(view, depth) {
    if (--remaining < 0 || depth > maxDepth)
      throw new RangeError("window is too large");
    if (typeof view === "string" || typeof view === "number")
      return document.createTextNode(view);
    const { type, props = {}, instance, onClick, onChange } = view;
    checkElement(type, props);
    // Older checkpoints lack IDs. Never match a gesture to an ambiguous ID.
    if (instance !== undefined) {
      if (
        !Number.isSafeInteger(instance) || instance <= 0
        || instances.has(instance)
      )
        throw new TypeError("invalid window instance");
      instances.add(instance);
    }
    let node;
    if (type === "trail") {
      if (!Number.isFinite(view.value)) throw new TypeError("invalid trail");
      node = trail(Math.max(0, Math.min(view.value, 100)), props);
    } else {
      const layout = type === "row" || type === "column";
      node = document.createElement(
        layout ? "div" : type === "title" ? "h3" : type,
      );
      if (layout || type === "title") node.part.add(type);
      if (type === "progress") {
        node.max = 100;
        if (Number.isFinite(view.value)) node.value = view.value;
      }
      // Older checkpoints used text-only titles and buttons.
      if (typeof view.text === "string") node.textContent = view.text;
      else if (typeof view.label === "string") node.textContent = view.label;
      else
        for (const child of view.children ?? [])
          node.append(draw(child, depth + 1));
    }
    apply(node, props);
    if (instance !== undefined) node.dataset.windowInstance = instance;
    for (const id of [onClick, onChange]) {
      if (id === undefined) continue;
      if (!Number.isSafeInteger(id) || id < 0)
        throw new TypeError("invalid window action");
      // Only legacy checkpoints need the index for matching. A mounted
      // button can keep its identity while every action gets renumbered.
      node.dataset.windowAction = instance === undefined ? id : "";
    }
    const toggle = onChange !== undefined
      && ["radio", "checkbox"].includes(node.type);
    if (onClick !== undefined || toggle)
      node.onclick = event => {
        // A change carries the click too. An already selected radio won't
        // change, so let its click reach the first handler like any other.
        if (toggle && !(node.type === "radio" && node.defaultChecked)) {
          event.stopPropagation();
          return;
        }
        if (onClick === undefined) return;
        event.stopPropagation();
        // A label forwards activation to its control. Wait for that click
        // rather than starting a second turn for the label.
        const control = event.target.closest("label")?.control;
        if (
          control?.onchange && control !== event.target
          && node.contains(control) && !event.target.closest("button")
        )
          return;
        // The action identifies the first listener, not the element hit.
        // Older renderers accept only the index and ignore the extra data.
        const target = event.target.closest("[data-window-instance]") ?? node;
        let args = String(onClick);
        if (target !== node || target.onchange) {
          const data = { id: target.getAttribute("id") ?? undefined };
          if (target.onchange) {
            data.value = target.value;
            data.checked = !!target.checked;
          }
          args += ", " + JSON.stringify(data);
        }
        dispatch("ui.click(" + args + ")", target);
      };
    if (onChange !== undefined) {
      node.onchange = event => {
        event.stopPropagation();
        const value = JSON.stringify(String(node.value));
        dispatch(
          "ui.change(" + onChange + ", " + value + ", " + !!node.checked + ")",
          node,
        );
      };
    }
    return node;
  }
  const view = JSON.parse(source);
  return view === null ? null : draw(view, 0);
}
