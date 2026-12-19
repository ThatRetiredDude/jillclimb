// The landscape art and page layouts live in the window stylesheets.
export const atlas =
  `var notes = {}, pins = [], journey = ["World"], place = journey[0];

function Atlas() {
  const [page, turn] = React.useState(0);
  const [saved, mark] = React.useState(pins);
  const [journal, write] = React.useState(notes);

  function seek(i) {
    place = journey[i];
    turn(i);
  }
  function visit(name) {
    journey = [...journey.slice(0, page + 1), name];
    seek(page + 1);
  }
  const regions = {
    Alpine: ["Sunrise Pass", "Glacier Lake", "Midnight Ridge"],
    Islands: ["Coral Bay", "Jade Narrows", "Amber Cove"],
    Desert: ["Rose Canyon", "Sunstone Mesa", "Violet Gulch"]
  };
  const names = Object.keys(regions);
  const region = names.find(r => regions[r].includes(place));
  const pinned = saved.includes(place);
  const toggle = () => mark(pins = pinned ? saved.filter(s => s !== place) : [...saved, place]);
  const record = e => write(notes = {...journal, [place]: e.target.value});
  const art = (r, i) => <div className="landscape" data-region={r} data-stop={i} />;

  let pane;
  if (place === "World") {
    pane = <main>{names.map(r =>
      <button key={r} onClick={() => visit(r)}>{art(r)}<b>{r}</b></button>
    )}</main>;
  } else if (!region) {
    pane = <section>
      <header>{art(place)}<h1>{place}</h1></header>
      <aside>{regions[place].map(stop =>
        <button key={stop} onClick={() => visit(stop)}>
          {stop} {saved.includes(stop) && "★"}
        </button>
      )}</aside>
    </section>;
  } else {
    pane = <article>{art(region, regions[region].indexOf(place))}
      <aside>
        <h1>{place}</h1>
        <label>Field note<textarea placeholder="What did you find?" maxLength={500}
          value={journal[place] || ""} onChange={record} /></label>
        <button aria-pressed={pinned} onClick={toggle}>{pinned ? "★ Pinned" : "☆ Pin stop"}</button>
      </aside>
    </article>;
  }
  return <div className="atlas">
    <nav>
      <button onClick={() => visit("World")} disabled={place === "World"}>Field Atlas</button>
      <button aria-label="Atlas back" disabled={!page} onClick={() => seek(page - 1)}>←</button>
      <button aria-label="Atlas forward" disabled={page + 1 === journey.length}
        onClick={() => seek(page + 1)}>→</button>
      {region && <button onClick={() => visit(region)}>{region}</button>}
      <span>{place}</span><small>★ {saved.length} / 9</small>
    </nav>
    {pane}
  </div>;
}
<Atlas />`;
