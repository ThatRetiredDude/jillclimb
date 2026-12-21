// The adapter checks each commit so mistakes roll back with the rest of the
// turn. The page checks again: a script can write the view binding directly.
export const maxNodes = 512;
export const maxDepth = 32;
export const maxView = 64 * 1024;

// Saved REPLs already know how to checkpoint data-* props. Each layer
// accepts its bundled filename, or false to leave that layer undrawn.
export const trailFiles = new Map([
  ["data-panorama", "ascent.webp"],
  ["data-climber", "climber.webp"],
]);

const tags = new Set((
  "article aside footer header h1 h2 h3 h4 h5 h6 main nav section address "
  + "blockquote div dl dt dd figure figcaption hr li ol p pre ul "
  + "a abbr b bdi bdo br cite code data del dfn em i ins kbd mark q ruby rp rt s "
  + "samp small span strong sub sup time u var wbr "
  + "table caption col colgroup tbody td tfoot th thead tr "
  + "button fieldset input label legend meter optgroup option output progress select textarea "
  + "column row title trail"
).split(" "));

const attributes = new Set((
  "id className title lang dir role tabIndex hidden "
  + "colSpan rowSpan scope start reversed dateTime "
  + "htmlFor checked disabled label max maxLength min minLength name placeholder "
  + "readOnly required rows cols size step type value low high optimum"
).split(" "));

const inputTypes = new Set(
  "text number range checkbox radio color search date time".split(" "),
);

function checkStyle(style) {
  if (typeof style !== "object" || !style || Array.isArray(style))
    throw new TypeError("expected a style object");
  for (const [name, value] of Object.entries(style)) {
    if (value == null || typeof value === "boolean") continue;
    if (
      !/^[a-zA-Z-][a-zA-Z0-9-]*$/.test(name) || name === "cssText"
      || !(typeof value === "string" || Number.isFinite(value))
    )
      throw new TypeError("invalid style: " + name);
    // Accept gradients, transforms and CSS math, not resource references
    // or escapes that could disguise them. CSP also denies network images.
    if (
      typeof value === "string"
      && /\\|\/\*|(?:url|src|image|image-set|paint)\s*\(/i.test(value)
    )
      throw new TypeError("unsupported style value for " + name);
  }
}

export function checkElement(type, props) {
  if (!tags.has(type))
    throw new TypeError("unsupported window element: " + type);
  if (typeof props !== "object" || !props || Array.isArray(props))
    throw new TypeError("expected window props");
  for (const [key, value] of Object.entries(props)) {
    if (key === "style") {
      checkStyle(value);
    } else if (type === "trail" && trailFiles.has(key)) {
      const file = trailFiles.get(key);
      if (value !== file && value !== false)
        throw new TypeError(key + " expects \"" + file + "\" or false");
    } else if (
      (!attributes.has(key) && !/^(aria|data)-[a-z0-9_-]+$/.test(key))
      || key === "data-window-action" || key === "data-window-instance"
      || !(typeof value === "string" || typeof value === "boolean"
        || Number.isFinite(value))
    ) {
      throw new TypeError("unsupported window prop: " + key);
    }
  }
  if (
    type === "input" && props.type !== undefined && !inputTypes.has(props.type)
  )
    throw new TypeError("unsupported input type");
}
