import { color, excerpt } from "./branch-map.js?v=BUILD";
import { differenceLabels } from "./branch-difference.js?v=BUILD";

export function createBranchReports(options) {
  const { element, number, branchName, checkpointTitle, outcome, differences } =
    options;
  const title = node => excerpt(node.action || checkpointTitle(node));

  function render({ shared, matched, groups }, pinned) {
    const through = number(shared.depth + matched);
    const at = number(shared.depth + matched + 1);
    const moves = groups.filter(g => g.label !== null);
    let headline = "First different input";
    if (!moves.length) headline = "Inputs match through here";
    else if (moves.length === 1) {
      const { members } = moves[0];
      headline = members.length === 1
        ? "Only " + branchName(members[0].branch) + " continues"
        : "Only " + members.length + " branches continue";
    }
    const region = element("section", "branch-difference");
    region.ariaLabel = "Branch comparison";
    function row(n, label, tag = "div") {
      const line = element(tag, "difference-at");
      line.append(element("code", "", n), " ", element("span", "", label));
      return line;
    }
    const context = element("div", "comparison-history");
    const origin = row(
      number(shared.depth),
      (pinned ? "Last shared on " : "Forked from ") + branchName(shared.branch),
    );
    const state = element("span", "origin-state");
    state.append(
      element("bdi", "", title(shared)),
      " ",
      element("code", "", outcome(shared)),
    );
    origin.append(" ", state);
    context.append(origin);
    if (matched && moves.length) {
      const range = matched === 1
        ? through
        : number(shared.depth + 1) + "–" + through;
      context.append(
        " ",
        row(range, matched === 1 ? "Matching input" : "Matching inputs"),
      );
    }
    const n = moves.length ? at : through;
    let heading;
    if (pinned) {
      heading = element(
        "h3",
        "selected-step",
        moves.length ? headline + " at step " : "Inputs match through step ",
      );
      heading.append(element("code", "", n));
    } else heading = row(n, headline, "h3");
    const body = element("div", "pair");
    const effects = new Map();
    for (const { label, members } of groups) {
      // The same input can have different saved outcomes.
      const byEffect = new Map();
      for (const member of members) {
        const { step } = member;
        if (!effects.has(step)) effects.set(step, step ? outcome(step) : "");
        const effect = effects.get(step);
        if (!byEffect.has(effect)) byEffect.set(effect, []);
        byEffect.get(effect).push(member);
      }
      for (const [effect, paths] of byEffect) {
        const group = element("div", "pair-step");
        group.setAttribute("role", "group");
        const names = element("div", "pair-names");
        for (const { branch } of paths) {
          const name = element("span", "pair-name", branchName(branch));
          name.style.setProperty("--track-color", color(branch));
          names.append(name, " ");
        }
        group.ariaLabel = paths.map(p => branchName(p.branch)).join(", ");
        group.append(names, element("bdi", "", label ?? "Ends at " + through));
        if (effect) group.append(" ", element("code", "", effect));
        const owner = paths[0].step?.branch;
        if (
          pinned && owner !== undefined
          && paths.every(p => p.step.branch === owner && p.branch !== owner)
        )
          group.append(
            " ",
            element("span", "inherited", "via " + branchName(owner)),
          );
        body.append(group, " ");
      }
    }
    // Short panes can scroll the pinned report. Keep the answer in
    // view even when its supporting history falls below the fold.
    if (!pinned) region.append(context, " ");
    region.append(heading, " ", body);
    if (pinned) region.append(context);
    return region;
  }

  function automatic(id) {
    const diff = differences()(id);
    if (!diff) return null;
    const { other, shared, matched, left, right } = diff;
    const [a, b] = differenceLabels(diff, title);
    const groups = [
      { label: a, members: [{ branch: id, step: left }] },
      { label: b, members: [{ branch: other, step: right }] },
    ];
    // The tree lists the parent first, then siblings from newest to oldest.
    if (other === shared.branch || (id !== shared.branch && id < other))
      groups.reverse();
    const region = render({ shared, matched, groups }, false);
    return { other, region, description: region.textContent };
  }

  function selected(ids) {
    const diff = differences().compare(ids, title);
    return diff && {
      diff,
      get region() {
        return render(diff, true);
      },
    };
  }

  return { automatic, selected };
}
