import { parseScript } from "./meriyah.min.mjs?v=BUILD";

// Preserve inline spaces, but not indentation or blank lines around children.
function text(value) {
  const lines = value.replaceAll("\t", " ").split(/\r\n?|\n/);
  return lines.map((line, i) => {
    if (i) line = line.replace(/^ +/, "");
    let end = line.length;
    if (i < lines.length - 1) {
      while (line[end - 1] === " ") end--;
    }
    return line.slice(0, end);
  }).filter(Boolean).join(" ");
}

export function transform(source) {
  if (!source.includes("<")) return source;

  // Leave JavaScript (including syntax this parser doesn't know yet) to
  // jillclimb. Only try JSX if a '<' actually interrupted the JS parse.
  const options = { next: true, webcompat: true };
  try {
    parseScript(source, options);
    return source;
  } catch (error) {
    if (source[error.start] !== "<") return source;
  }
  let program;
  try {
    program = parseScript(source, { ...options, jsx: true, ranges: true });
  } catch (error) {
    if (!error.loc) throw error;
    const { line, column } = error.loc.start;
    const reason = error.start === source.length
      ? "unexpected end of input"
      : error.description.replace(
        /^Expected corresponding JSX closing tag for .+/,
        "mismatched closing tag",
      )
        .replace(/^[A-Z](?=[a-z])/, c => c.toLowerCase());
    throw new SyntaxError(`invalid JSX at ${line}:${column + 1}: ${reason}`);
  }
  const last = program.body.findLast(statement =>
    statement.type !== "EmptyStatement"
  );
  const preview = last?.type === "ExpressionStatement" ? last.expression : null;

  // Replace only outermost JSX ranges. Re-enter JavaScript inside {...}
  // so nested JSX in callbacks, conditionals, etc. uses the same rules.
  function js(node) {
    const elements = [];
    const pending = [node];
    while (pending.length) {
      const part = pending.pop();
      if (part.type === "JSXElement" || part.type === "JSXFragment") {
        elements.push(part);
      } else {
        for (const field of Object.values(part)) {
          if (field && typeof field === "object") pending.push(field);
        }
      }
    }
    let offset = node.start;
    let result = "";
    for (const child of elements.sort((a, b) => a.start - b.start)) {
      result += source.slice(offset, child.start);
      result += child === preview
        ? `ui.render(${element(child)})`
        : `(${element(child)})`;
      offset = child.end;
    }
    return result + source.slice(offset, node.end);
  }

  function value(node) {
    switch (node.type) {
      case "Literal":
        return JSON.stringify(node.value.replace(/\r?\n[ \t]+/g, " "));
      case "JSXText": {
        const content = text(node.value);
        return content && JSON.stringify(content);
      }
      case "JSXExpressionContainer":
        return node.expression.type === "JSXEmptyExpression"
          ? ""
          : `(${js(node.expression)})`;
      case "JSXSpreadChild":
        return `...(${js(node.expression)})`;
      default:
        return element(node);
    }
  }

  function prop(attribute) {
    if (attribute.type === "JSXSpreadAttribute")
      return `...(${js(attribute.argument)})`;
    const { name, value: item } = attribute;
    // Even __proto__ is an ordinary prop, never an object literal setter.
    return `[${JSON.stringify(source.slice(name.start, name.end))}]:${
      item ? value(item) : "true"
    }`;
  }

  function element(node) {
    const opening = node.openingElement;
    let tag = "React.Fragment";
    if (opening) {
      const { name } = opening;
      tag = source.slice(name.start, name.end);
      if (name.type === "JSXMemberExpression") {
        if (tag.includes("-"))
          throw new SyntaxError("unexpected '-' in JSX member name");
      } else if (/^[a-z]|[-:]/.test(tag)) tag = JSON.stringify(tag);
    }
    const attributes = opening?.attributes.map(prop);
    const props = attributes?.length ? `{${attributes.join(",")}}` : "null";
    const children = node.children.map(value).filter(Boolean);
    return `React.createElement(${[tag, props, ...children].join(",")})`;
  }

  return js(program);
}
