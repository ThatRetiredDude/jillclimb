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

export function transform(source, copied) {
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

  // A function can start inside a JSX expression and end on a closing
  // tag. Even an empty slice locates a boundary of the replacement.
  let script = "";
  function copy(start, end) {
    copied?.(script.length, start, end);
    script += source.slice(start, end);
  }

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
    for (const child of elements.sort((a, b) => a.start - b.start)) {
      copy(offset, child.start);
      script += child === preview ? "ui.render(" : "(";
      element(child);
      script += ")";
      offset = child.end;
    }
    copy(offset, node.end);
  }

  function expression(node, spread = false) {
    script += spread ? "...(" : "(";
    js(node);
    script += ")";
  }

  function value(node, separator = "") {
    switch (node.type) {
      case "Literal":
        script += separator
          + JSON.stringify(node.value.replace(/\r?\n[ \t]+/g, " "));
        break;
      case "JSXText": {
        const content = text(node.value);
        if (content) script += separator + JSON.stringify(content);
        break;
      }
      case "JSXExpressionContainer":
      case "JSXSpreadChild":
        if (node.expression.type !== "JSXEmptyExpression") {
          script += separator;
          expression(node.expression, node.type === "JSXSpreadChild");
        }
        break;
      default:
        script += separator;
        element(node);
    }
  }

  function prop(attribute) {
    if (attribute.type === "JSXSpreadAttribute")
      return expression(attribute.argument, true);
    const { name, value: item } = attribute;
    // Even __proto__ is an ordinary prop, never an object literal setter.
    script += `[${JSON.stringify(source.slice(name.start, name.end))}]:`;
    if (item) value(item);
    else script += "true";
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
    script += `React.createElement(${tag},`;
    if (opening?.attributes.length) {
      for (const [i, attribute] of opening.attributes.entries()) {
        script += i ? "," : "{";
        prop(attribute);
      }
      script += "}";
    } else script += "null";
    for (const child of node.children) value(child, ",");
    script += ")";
  }

  js(program);
  return script;
}
