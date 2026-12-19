// This adapter and the three inlined modules run only inside jillclimb.
// The page reads the last commit without executing components or effects.
let __jillclimbView = "null";
let __jillclimbFailure;
(() => {
  if ("ui" in globalThis || "React" in globalThis) return;

  // The scheduler has a private logical clock. Finish ready work in the
  // guest job queue before snapshotting, never in a page timer after seek.
  let time = 0;
  const performance = { now: () => time };
  const setImmediate = task => {
    Promise.resolve().then(task);
  };
  function setTimeout(task, delay = 0) {
    const timer = { task };
    const due = time + delay;
    setImmediate(() => {
      if (!timer.task) return;
      time = Math.max(time, due);
      timer.task();
    });
    return timer;
  }
  function clearTimeout(timer) {
    timer.task = null;
  }

  const React = {};
  (function(exports) {
    // @react-core
  })(React);
  const scheduler = {};
  (function(exports) {
    // @scheduler
  })(scheduler);
  const module = {};
  (function(module, require) {
    // @reconciler
  })(module, name => {
    if (name === "react") return React;
    if (name === "scheduler") return scheduler;
    throw new Error("unknown renderer dependency");
  });

  const h = React.createElement;
  // react-reconciler/constants, pinned with the renderer.
  const concurrentRoot = 1;
  const discreteEventPriority = 2;
  let priority = 0;
  let commit = { actions: [] };
  let lastInstance = 0;

  // @elements

  function fieldKey(type, props) {
    if (type === "input")
      return props.type === "checkbox" || props.type === "radio"
        ? "checked"
        : "value";
    if (type === "select" || type === "textarea") return "value";
  }

  function serialize(tree) {
    const view = JSON.stringify(tree);
    if (view.length > maxView)
      throw new RangeError("window exceeds " + maxView + " characters");
    return view;
  }

  // Action indices address this commit. An instance identifies the same
  // control after a field edit moves it or changes its handler.
  function encode(children) {
    const actions = [];
    let remaining = maxNodes;
    function visit(node, depth, click) {
      if (--remaining < 0 || depth > maxDepth)
        throw new RangeError("window is too large");
      if (typeof node === "string") return node;
      const { type, props, children } = node;
      const attrs = Object.create(null);
      const view = { type, props: attrs };
      for (const [key, value] of Object.entries(props)) {
        if (key === "children" || value == null) continue;
        if (key === "onClick" || key === "onChange") {
          if (typeof value !== "function")
            throw new TypeError("expected a handler for " + key);
          if (key === "onClick") {
            click = { handler: value, parent: click, attrs };
            view.onClick = actions.push(click) - 1;
          }
        } else {
          attrs[key] = value;
        }
      }
      checkElement(type, attrs);
      const key = fieldKey(type, props);
      // A descendant without a handler can still be the target of a
      // deferred click. It must follow its own key, not the handler's.
      if (key || type === "button" || click)
        view.instance = node.instance;
      if (props.onChange != null) {
        if (!key)
          throw new TypeError("use onChange on an input, select or textarea");
        if (view.onClick !== undefined)
          throw new TypeError("use either onClick or onChange on this control");
      }
      if (key) {
        if (props[key] == null && node.field[key] !== undefined)
          attrs[key] = node.field[key];
        view.onChange = actions.push({ node, key, attrs, click }) - 1;
      }
      if (type === "trail") {
        if (!Number.isFinite(props.value))
          throw new TypeError("trail expects a number");
        view.value = props.value;
      } else if (type === "title") {
        if (children.some(child => typeof child !== "string"))
          throw new TypeError("title expects text");
        view.text = children.join("");
      } else {
        view.children = children.map(child => visit(child, depth + 1, click));
      }
      return view;
    }
    const top = children.length === 1
      ? children[0]
      : { type: "column", props: {}, children };
    const tree = children.length ? visit(top, 0) : null;
    return { tree, view: serialize(tree), actions };
  }

  // React's persistence mode builds a new set of children for each commit.
  // No host instance holds a DOM reference.
  const empty = () => null;
  const append = (parent, child) => {
    if (child !== null) parent.children.push(child);
  };
  const renderer = module.exports({
    isPrimaryRenderer: true,
    supportsPersistence: true,
    supportsMicrotasks: true,
    scheduleMicrotask: setImmediate,
    scheduleTimeout: setTimeout,
    cancelTimeout: clearTimeout,
    noTimeout: -1,
    getCurrentUpdatePriority: () => priority,
    setCurrentUpdatePriority: value => {
      priority = value;
    },
    resolveUpdatePriority: () => priority || discreteEventPriority,
    shouldAttemptEagerTransition: () => false,
    maySuspendCommit: () => false,
    maySuspendCommitOnUpdate: () => false,
    maySuspendCommitInSyncRender: () => false,
    getRootHostContext: empty,
    getChildHostContext: empty,
    getPublicInstance: empty,
    prepareForCommit: empty,
    resetAfterCommit: empty,
    detachDeletedInstance: empty,
    shouldSetTextContent: () => false,
    finalizeInitialChildren: () => false,
    createInstance(type, props) {
      if (!Number.isSafeInteger(++lastInstance))
        throw new RangeError("too many window elements");
      return {
        type,
        props,
        instance: lastInstance,
        children: [],
        field: fieldKey(type, props) ? {} : null,
      };
    },
    cloneInstance: (node, type, old, props, keep) => ({
      type,
      props,
      // React clones a mounted element on update and creates a new one on
      // remount. Edits follow that identity even if action indices move.
      instance: node.instance,
      field: node.field,
      children: keep ? node.children : [],
    }),
    cloneHiddenInstance: empty,
    cloneHiddenTextInstance: empty,
    createTextInstance: value => value,
    appendInitialChild: append,
    createContainerChildSet: () => ({ children: [] }),
    appendChildToContainerChildSet: append,
    finalizeContainerChildren(container, next) {
      next.commit = encode(next.children);
    },
    replaceContainerChildren(container, next) {
      commit = next.commit;
      __jillclimbView = commit.view;
    },
  });

  // Uncaught render and effect errors unmount the React root. Reject the
  // entire turn, including that unmount, even if it ran in a later job.
  function failed(error) {
    __jillclimbFailure = "window render failed";
    __jillclimbFailure = "window render failed: " + String(error);
  }
  const root = renderer.createContainer(
    {},
    concurrentRoot,
    null,
    false,
    null,
    "",
    failed,
    empty,
    empty,
    empty,
  );

  // Keep the original path even if a callback replaces the whole tree.
  function bubble(click, target) {
    let stopped = false;
    const event = {
      type: "click",
      target,
      stopPropagation() {
        stopped = true;
      },
    };
    for (; click && !stopped; click = click.parent) {
      const { handler, attrs } = click;
      event.currentTarget = { id: attrs.id };
      handler(event);
    }
  }

  function edit(action, value) {
    const { node, key, attrs } = action;
    if (node.props[key] != null) return;
    node.field[key] = attrs[key] = value;
  }

  const ui = {
    render(element) {
      if (typeof element === "function") element = h(element);
      renderer.updateContainerSync(element, root, null, null);
      renderer.flushSyncWork();
    },
    click(index, target) {
      const click = commit.actions[index];
      if (!click?.handler)
        throw new RangeError("no such window button");
      renderer.flushSyncFromReconciler(() =>
        bubble(click, target ?? { id: click.attrs.id })
      );
    },
    change(index, value, checked) {
      const action = commit.actions[index];
      if (!action?.node)
        throw new RangeError("no such window control");
      const { key, attrs, node, click } = action;
      const target = { id: attrs.id, value: String(value), checked: !!checked };
      const toggle = key === "checked";
      if (node.props[key] == null) {
        edit(action, target[key]);
        if (attrs.type === "radio" && attrs.name && target.checked) {
          for (const other of commit.actions) {
            if (
              other !== action && other.key === "checked"
              && other.attrs.type === "radio" && other.attrs.name === attrs.name
            )
              edit(other, false);
          }
        }
        // Even a handler that only sets a global needs a committed view.
        // Updating these data slots never invokes a component or effect.
        try {
          __jillclimbView = commit.view = serialize(commit.tree);
        } catch (error) {
          failed(error);
          return;
        }
      }
      const handler = node.props.onChange;
      renderer.flushSyncFromReconciler(() => {
        if (toggle && click) bubble(click, target);
        if (handler) handler({ type: "change", target, currentTarget: target });
      });
    },
    useState: React.useState,
    column: (...children) => h("column", null, ...children),
    row: (...children) => h("row", null, ...children),
    title: text => h("title", null, text),
    button: (label, onClick) => h("button", { onClick }, label),
    progress: value => h("progress", { value }),
    trail: value => h("trail", { value }),
  };
  Object.defineProperties(globalThis, {
    React: { value: React },
    ui: { value: Object.freeze(ui) },
  });
})();
