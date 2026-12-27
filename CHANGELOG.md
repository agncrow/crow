# Changelog

Crow is in alpha: the syntax may change between releases, `crow fix`
migrates what it can, and a breaking change bumps the minor version.
Each release lists what breaks first. This file summarises; the commit
history says the rest.

## Unreleased

### Breaking

- A parameter's `.ok`, `.reason`, `.kind` and `.trace` are refused
  before the program runs, in both modes: a failure never enters a
  function (a call handed one is that failure, and its body never runs),
  so the check could never fire, and the failure it was written for had
  gone past the function to its caller. Ask where the value is made,
  before the call. A helper whose parameter a copy holds as a parsed
  value (whose `.ok` asks for JSON's null) keeps its check. Magpie's HTTP
  door, asking its reply's parameter, never answered a refused request;
  crow's ClickHouse driver asked an exchange's answer the same way (its
  connection is let go after any failed exchange, so nothing came of
  it), and now asks where the exchange is made.
- A part's declarations are inlined under its path and the name joined
  by `·` (`sim·clock·head`, `greet·loud`), never by an underscore, a mark
  no name a program writes holds. An app with parts reports its parts'
  baseline entries as removed and new until they are accepted once
  (`crow check`, then `a`), a served app's `.events` script names its
  handlers and fields so (`board·door·log_in`), as an app's book does
  (`crow book`: `sim·clock·play`), and a failure's trace names a part's
  function so (`main.shapes·picky:3`). A program that reached a part's
  declaration by the spelling it had been inlined as (`greet_loud[…]`
  for `greet.loud[…]`) is refused, and offered the qualified name.
- A scenario of an app's baseline is keyed by its file's path and its
  name joined by `·` (`scenario board·door·the_door_lets_people_in_and_out`,
  stored as `scenario.board.door.the_door_lets_people_in_and_out.txt`):
  an app with named tests that open it reports each scenario as removed
  and new until it is accepted once (`crow check`, then `a`).
- A name may not begin with two underscores: such names are the
  compiler's own (its temporaries, its hidden forms, the compiled
  program's items), and a program's is refused where it is written,
  `'__x' begins with two underscores, as only the names Crow makes do —
  write '_x'`. A field after a dot may still (`j.__room`). Written by a
  program, `__pick_items[…]` had reached the hidden form `xs[mask]`
  lowers to.
- Text of a day that does not exist is refused wherever a moment is read
  (`moment['2026-02-29']` had answered 1 March), and so is an offset past
  a day (`+24:00`) and a parsed number past the moments a moment holds. A
  time without seconds keeps its offset (`2026-02-28T10:00-05:00` had been
  read as 10:00 UTC), and a CSV column that holds such a day is text.
- A mask compares whole numbers exactly: an id past 2^53 no longer matches
  its neighbours, and a join, a window's span and an as-of join tell them
  apart too. Two masks of two lengths joined with `and` or `or` stop in
  both modes, naming the two (compiled, the shorter's length had been
  answered; parity 628).
- A window skips a NaN, as a group does (one had made every window after it
  NaN), and over nothing but NaN each answers NaN (parity 657); an infinite
  cell counts in its own windows alone.
- A right and an outer join keep the right frame's rows whose key is
  missing, and 0 and -0 are one key in a join, a group, a sort and among
  distinct cells.
- A cast over a column answers each cell as the cast of one value does: a
  cell past the ints is missing in `int[column]` (it had been the largest
  int), and `str[column]` writes `NaN`.
- `$1x` in `sub`'s replacement is the first group and an `x` (it had been
  a group named `1x`, which is empty): write `${name}` before a letter.
- A group's sum of ints past 64 bits stops the program, as a window's does
  (it had wrapped).
- A NaN has one place in a tensor's order, as in numpy: last in `sort`,
  `argsort`, `topk` and `unique`, the answer of `max` and `argmax`; `clip`
  keeps it (parity 598).
- `arange` makes each item as start + i * step, so it always ends; an
  item's last digit may differ. A shape past 64 bits, a power past 2^32
  bits and a sparse matrix too large to be dense are refused, and a
  decimal's text writes at most a million zeros by its exponent. A
  program's own seed holds under `CROW_SEED`.
- `web.auth`'s `verify` refuses a token whose `nbf` (not valid before) is
  still ahead, as RFC 7519 asks, and verifies nothing with an empty
  secret: an environment variable set to nothing had let in whoever
  signed with an empty one (module test in src/modules/auth.co).
- A route or a page that cannot be served ends the program before it
  listens, with the route and the reason in Crow's own spelling: a second
  route at one address and method, a path without its slash, a segment
  that begins with `*`, one address naming its part two ways, a page
  where a route stands. It had been a panic in the HTTP library's words.
  A method no route answers (`'PURGE'`) had been served as `GET`, in
  silence, and is refused the same way.
- `text`, `html`, a stream and an answer that names no type say
  `charset=utf-8`: a browser had read `café` in its reader's old encoding.
  A test that compares the whole content type names it now.
- A dependency's name that is a path (`../../notes` had removed that
  folder of the reader's), a package's link that leaves its repository,
  and a reference that is no tag, branch or commit are refused. So are a
  package's directory outside its repository, by a link or by `..` (the
  reader's own files had been installed as the package's), and two names
  that differ in capitals alone, which are one folder on a Mac's disk.
- `crow install` takes the place only of what an install put in
  `crow_modules/`: a folder of the reader's own there stops it, named; it
  had been deleted without a word. A package kept there by hand is moved
  away, or linked from the crowfile (`models = '../models'`).
- A write whose connection is lost while it runs is not sent again: its
  failure says that whether it took effect is not known. It had been sent
  twice. A read is asked again, as before. A statement that runs what is
  written elsewhere (`CALL`, `DO`, `EXECUTE`, an `EXPLAIN ANALYZE` of a
  write) is a write, and stands in its handler's transaction; it had
  landed though the handler stopped.
- A commit whose answer was lost is told as one nobody knows the end of,
  by `transact` and to the reader of a page: it had been told as rolled
  back, and that nothing changed, where the rows were there.
- `NOT IN ?` with an empty list leaves nothing out. It had found no row at
  all on SQLite and Postgres, where `NOT IN (NULL)` is never true.
- A migration's file that begins a transaction and does not commit it is
  refused before it runs: it had been told as applied, and all it did, its
  record too, was undone as the command ended.
- A rehearsal (`crow check`) opens no connection: `open` and `listen` of
  `use sys` are recorded there and answered by an error value. They had
  connected, and what the program sent had been sent. A recording
  (`--record-fixtures`) asks a Postgres server in a session that only
  reads, so a `SELECT` of a function that writes writes nothing.
- A baseline names a database without its password. It had been written
  into `.crow/baseline/`, which is committed: accept the change, and change
  a password that was committed so.
- The HTTP client keeps an `authorization`, a `cookie` and a `host` line to
  the server they were given for: they had followed a redirect to any
  other. An answer shorter than it said it would be, and a header holding a
  line break, are errors, and so is a status or a length of more digits
  than any has, which had stopped the program that asked.

### Added

- `crow guide` prints how to write Crow, for a coding agent: the loop, the
  language on one page and the habits Crow refuses, with a page a topic
  (`crow guide tests`) and one of signatures for each module (`crow guide
  math`), generated from the compiler's tables. The pages are in the binary,
  so they match the crow that prints them; `crow guide --write
  .claude/skills` puts them where an agent finds them by itself, and `crow
  new` writes an `AGENTS.md` that names the command. They live in
  `skills/crow`: `crow test --book` runs their blocks, and `crow test
  --docs` holds the signatures and each row of the habits to the compiler.
  `docs/crow-for-llms.md` is now generated from them.
- A bound input takes `id`, `class` and `tip`, as any element does:
  `field['Name', name, id = 'f-name', class = 'ctl']`, and `select`,
  `slider`, `checkbox`, `toggle`, `radio` and `tabs` alike. They go on the
  outermost element the input draws — the one holding its label's words
  and its input — the classes after Crow's own, so the id names both; in
  the tree as data the control carries them beside what it shows, and
  read back from a compiled page's markup it says the same. An input
  given none is drawn as it was, byte for byte (parity 540). Pages had
  wrapped each input in a `div` only to give it an id.
- A bound input takes `change = handler`: once the reader's change is
  written to the variable, the handler (which takes nothing, and is
  named, as `click`'s is — both refused where written, errors k73, k74)
  runs in the same round, with one render. A `field`'s runs when the text
  is committed (the browser's `change`), not at each key. The page sends
  the handler with the change and the server runs it only where the
  render offered it; the tree as data lists it among the control's
  events. In a test, `change[a, 'var', v]` runs it too. An input given an
  id, class, tip or change is still bound: a change to it alone is a
  values turn (parity 541, served 50 and 51).
- Tests find, press and type by id: `'#the-id'` and `'tag#the-id'` in
  `elements[]`, `style[]` and descendant chains (`'#f-name input'`);
  `click[a, '#go']` runs what the element's click names, with its
  arguments (a confirm's handler, answered yes), refused for a missing or
  shared id, no click, or `disabled`; `change[a, '#f-name', v]` sets the
  variable the input of that id binds and runs its change, a choice it
  does not offer refused. `box[]` refuses an id: its boxes carry tags and
  classes (tests/by_id_harness.co, both modes).
- The dev panel says which derivations each turn computed and how many
  times (`"derived": {"total": 1}`), and a served test holds it with a
  `{"derived": …}` step: served 52 shows a derivation read five times in a
  handler's run and its render computed once, in both modes, and one
  nothing moved not computed.
- A table shows a column's cells in a format:
  `table[f, formats = map[pnl = 'money', qty = 'whole', pct = 'percent',
  at = 'datetime']]`, and `number:N`, `date`, `time`. Sorting, `delta` and
  alignment read the values underneath; the tree as data carries the
  words shown beside the values. An unknown format or a column the frame
  lacks stops the render (parity 543, 544).
- A tip shows on a touch screen: holding a finger on an element with
  `tip = '…'` for half a second shows its words beside it, and that press
  does not click; a tap clicks as before (the page's script, both modes).
- Views made in a loop keep their ids, on their elements and bound inputs,
  through a list a local holds and a view it is handed to, in both modes
  and in the tree a drawn page is sent (parity 542).
- A mobile theme for served pages: on a phone (a coarse pointer, a side
  under 600px) every page gets 16px text, 44px controls, rows that wrap,
  grids in one column, tables and code that scroll in their own box, and
  layers inside the safe area, with no change to its views. The kernel
  stylesheet's sizes are now tokens (`--crow-font-size`,
  `--crow-control-font`, `--crow-target`, …) set to the values they had,
  so the desktop look is unchanged; the theme gives them a phone's
  values. `data-surface="mobile"` / `"desktop"` on `<html>` forces either.
  The page shell's viewport meta adds `viewport-fit=cover`.
  `tests/mobile/check.py` measures pages as a phone in headless Chrome
  and holds the desktop's computed styles to a recording.
- `*` of tensors of more than two axes is the matrix product of each
  batch item: it multiplies over the last two axes, the axes before them a
  batch that broadcasts as an element-wise operation's shapes do (`a * b`
  of a `[8, 3, 4]` and a `[8, 4, 5]` is a `[8, 3, 5]`; a matrix beside a
  batch meets every item). `grad` differentiates it, and under `gpu[]` it
  stays on the GPU. It had taken two matrices only, so a batch was a loop
  in Crow over its items. A tensor of one axis is still refused, in new
  words (`needs tensors of two axes or more`).
- A widget may state what a headset's drawn page draws it as:
  `widgets/<name>.drawn.json` beside its module, served at
  `/_widget<page>?m=<name>&drawn=1` (404 where there is none). Lory's
  drawn page draws charts, tables and words from it
  (one-view-design.md, phase 4).
- An `img`'s `src`, `width` and `height`, and an `svg` the page writes
  as markup, reach the tree's JSON: the svg with a `data:` address of
  its markup (`src`), so a drawn page draws it as a picture.
- A served page's views are kept with what they read (one-view-design.md,
  phase 2): after an event or a tick only the views whose facts,
  derivations or arguments moved run again, in both modes, and the rest
  hand back their last node, whose page nodes are shared from render to
  render so the diff passes over them. A view that reads the clock,
  draws a random number, or reads `captured`, `running` or the notice
  runs at every render. The page is the page running every view makes:
  `CROW_VIEW_CACHE=check` runs every view and stops a render that would
  differ, `CROW_VIEW_CACHE=off` runs every view. On a page with a ticking
  value beside a 1,500-row table a tick's server time went from 7.7 ms to
  0.2 ms; finchdash's pages, whose events move the view that holds their
  big table, held level at an event and ticked up to a third faster. A
  view handed arguments whose text passes 4 KiB (a list of a thousand
  rows) is not kept, and runs. The dev panel shows how many views each
  render ran and kept. A view a render did not reach — a tab not shown —
  is kept for a later one, up to 1,024 views holding 50,000 nodes, the
  least recently used let go first: finchdash's /reports switched tabs in
  4.95 ms of server time at the median, from 7.5 ms. What a kept view's
  subtree offers the page is read once while it is kept. The test
  harness's interpreted pages keep views as a served page does.
- A served page's live values are set, not rendered (one-view-design.md,
  phase 3): a text, number or truth a view shows from facts and
  derivations alone (a clock, a price, a progress bar, a computed
  `disabled`) is a binding the compiler finds, and a turn in which only
  such values moved runs no view and sends them as a `values` message,
  in both modes, the page byte for byte the page a render makes.
  Nothing is written in the program. On a page with a ticking clock
  beside a 1,500-row table a tick ran no view where it ran two, and sent
  110 bytes where it sent 202. `CROW_VIEW_CACHE=check` renders after a
  values turn too and stops a session whose pages differ;
  `CROW_VALUES=off` renders every turn. Two served scripts' dev panel
  counts read the values set where they read views run and kept.
- Live values are followed through a local a view assigns once, through
  a function of the program's that only computes, and through a
  parameter of a view that shows it only in bound places: the call gets
  a copy for its site that leaves that argument out of its key, and is
  kept, its places set, when only that value moved (one-view-design.md,
  phase 3 finished). A list, frame or record handed straight from a fact
  or a derivation keys a view's call by the source's version, not its
  contents. A render in which nothing moved checks no kept view's
  derivations but those that answer by the moment. A test's own reads of
  a derivation go through its session's cache, interpreted, as compiled.
  A client that draws the page opens its socket with `drawn=1` and is
  sent the tree as data (`{"type": "tree"}`) and the values by binding id
  (`{"type": "values", "ids": {...}}`); an HTML page is sent what it was.
  `CROW_FOLLOW=off` and `CROW_SETTLE=off` turn the following and the
  idle check off, to measure against. The served script
  `41_a_tab_switched_back_keeps_its_views` reads one view run and one
  kept where it read two run: its tab's fact is read only in bound texts.
- A growing int (`floor[…]`, `round[…]`, an int past 64 bits), a
  decimal and a moment are live values as an int is: shown as a child,
  through a local or through a view's parameter, they are set by a
  `values` message with no view run, in both modes, as a render shows
  them; an int widened into a function that takes a growing int is
  followed too. On a page with a ticking `floor[…]` clock beside a
  1,500-row table a tick ran no view where it ran three, and sent 174
  bytes where it sent 344. finchdash's playing Simulation tick runs 10
  views where it ran 13 (its play bar is set), and still renders: its
  play-head reaches widget props. A bound control's variable stays a
  text, an int, a float or a truth. `crow test --served` fails a
  `.events` script that is not a JSON list of steps, which it had run as
  no steps. Following values was measured again on finchdash's /reports
  tab switches, two servers interleaved switch by switch: it costs
  nothing measurable (−0.3 to +0.4 ms paired, around 8 ms); the
  millisecond noted before was the spread between runs.
- A served page is drawn in a headset from its own `ui` view
  (one-view-design.md, phase 4). With the `live` feature a server serves
  a drawn page at `/_drawn<path>`, from `CROW_DRAWN` or `~/.crow/drawn`.
  Lory's `packages/drawn` is the page; it is not shipped with Crow. The
  drawn page draws the tree in WebGL and sends every event back as the
  HTML page does. The tree as data says more for it:
  - a click that asks first says what it then sends (`ask`);
  - an event says its value as the page sends it (`value`);
  - a table's rows say each row's sends and shown texts, its sorted
    headers' and its pager's values (`TableOf::sends`);
  - a chart says its moments as seconds and what its seek bands send;
  - markup, which a compiled page hands on for a node it kept in a
    variable, is also read back as the tree's own kinds (`read`): its
    fields, checks, choices, selects, sliders, icons and frame tables,
    and its elements with their wiring.

  An HTML page is sent what it was, byte for byte.
- A drawn client that opens its socket with `changes=1` is sent the tree
  whole only on connecting, on a route change and on a resync; any other
  answer that moves the page's structure is `{"type": "changes"}`, each
  change a node replaced, an element's own fields set or its children
  spliced, at a path through the tree's children
  (one-view-design.md, "Phase 4, after the first headset run"). The
  server falls back to the whole tree when the changes are not under
  three quarters of it. A pager's press on finchdash's Execution page is
  answered by 3.2 KB where it was the 24 KB tree. The tree sent a drawn
  client leaves out a markup node's `html` beside its `read`, and a
  frame table's row markup. A client without `changes=1`, and an HTML
  page, are sent what they were.
- Compiled, `p.c = f[p.c]` hands the field to the call and takes it back,
  where it copied it.
- `key = …` on an element keys it among its siblings: a reorder moves
  keyed children (a `move` change), each with what it holds.
- A page runs a function as a session opens it: `page['/budgets',
  render, url = ['day'], init = load]` runs `load` once on each new
  session, after the address's facts are read and before the first
  render, as a handler runs — one transaction that writes the session's
  facts, reads derivations and may `notice`; a stop lands nothing and
  is told as a stopped click's is. A click, a tick, a resync and a tab
  coming back to its session run nothing; a new tab or a reload is a
  new session and runs it again. `init` is handed nothing (the page's
  `url` facts carry what the address holds), and a function with
  parameters is refused, in both modes; a page a function registers
  carries it too. A test opens a session that runs it with
  `app[render, init = load]`, compiled or not, and a test's program
  keeps a page's init wired though it runs no top-level line. Before,
  a page's values to be read fresh for each reader were facts computed
  once as the server started (finchdash's guardrails, stale after a
  save until a restart).
- The editor colours each name by what it is: `crow lsp` answers
  semantic tokens — a parameter, a variable, a function, a struct, a
  field, a module — told from the document's own declarations as a
  rename reads them. The grammar had coloured every `name[` as a call,
  a variable indexed (`b[0]`) and a struct made (`App[3, 2]`) alike, and
  left a function handed on (`sys.frames[draw]`) plain. A builtin, a
  constant and a standard module's function are marked as Crow's own, a
  derivation and a module's value as read-only, and each declaration as
  one; the names in a string's interpolations are told too. VS Code's
  extension asks for them by the legend the server announces (package
  and install it again from a checkout) and shows them in `.co` files
  whatever the theme decides for other languages, and a document that
  does not lex keeps its last colours until it does. The grammar knows `derive`,
  `break`, `continue` and `then`, and `test` where a test starts.
- A page enters a headset with the room seen through the drawing:
  WebXR's `immersive-ar`, by the page's Enter AR button or the program's
  `@ar`, as `@vr` enters one's own world. A frame says whether one can be
  entered (`ar`) and what is seen behind the drawing (`blend`: `opaque`
  on a screen, `alpha-blend` or `additive` in such a headset), so a
  program clears to transparent where the room should show; a failure to
  enter is said as `what` `ar`, never silently.
- `@sound` plays a sound the program made, sample by sample: its rate,
  its channels, when it starts (seconds from now, on the page's audio
  clock) and its samples, the channels interleaved, as `f32:…` or
  `base64f32:…`. `@tone` had been a page's only sound, one oscillator's.
- A migration's file may hold several statements. The file and its record
  are one transaction, so it is applied whole or not at all, and once
  however many programs start together.
- `CROW_DESCRIBE_SECONDS`: how long a build waits for a database to say what
  a statement answers (half a minute). A database's url takes a password
  written with `%` and its byte (`p%40ss`), and an IPv6 host in brackets; the
  password stands in no message and on no command line.

### Changed

- A served interpreted page reads its derivations through the session's
  cache, as the compiled program does: computed once per change, not at
  every read — its handlers and the test harness's pages too, a fact a
  handler writes moving what reads it before the handler's next read. A
  handler runs on the render thread's copy of the program with only the
  facts that moved loaded, where a copy had been made at every event. A derivation recomputed to an equal list, map or record keeps
  its readers as they are (early cutoff), in both modes; numbers, texts
  and bools already did.

- A view interpreted is a tree of what it says, not markup: each
  element's kind and options, its events, each control with the fact it
  is bound to, a table's rows, a chart, a widget, text, and markup that
  arrives as HTML (`crow_web::view::tree`, one-view-design.md). One
  builder makes it and one renderer writes the page from it, the markup
  each page had, byte for byte; the tree as data (`tree::to_json`) is
  what a headset's renderer will read. A view handed to a builtin, an
  operator or JSON is its markup, as it was. A page the browser builds
  from its markup as written is no longer written and read back for the
  live runtime or a test's `html[a]` (a page of 1,500 rows rendered 200
  times in a test: 1.94 s, now 1.35 s).
- A compiled view builds the same tree through the same builder: the
  emitted code hands `tree::element` and the control builders its values
  and bakes no layout or tags in. A table's rows, an icon and a chart are
  the page's nodes in both modes, not markup read back, and the events a
  page offers are read from its tree; only markup (`doc.markdown`,
  `menu`, `pager`, a markup value) is scanned.

### Fixed

- A loop that acts through the standard library's layer (`use sys`) keeps
  its order, in both modes, as one over any effect does. The layer's
  builtins had not said that they act, so a loop that stored a file, kept a
  note on a connection or put a socket's bytes back ran on many cores: of 64
  files stored at one path the one left was round 35's, and of eight notes
  one or more was lost, with nothing said (parity 648). `crow check` had
  taken a function that calls them for a pure one and run it on inputs of
  its own: it wrote files named after them, and handed them to the shell
  through `start`. It now leaves such a function alone, its reach names
  `shell`, `network` and `files.write` where a part starts a process, opens
  a connection or stores a file, and a rehearsal records `start` and
  `store` instead of running them. A row that answers nothing and does not
  say what it does fails the table's own test.
- `crow check` probes a function that calls one of the program's own named
  as a builtin of a module the program does not use (`link`, `move`,
  `start`), and a handler's baseline follows such a function in place of
  naming an effect of the file layer's: accept the change once.
- A control bound to a whole number that grows past 64 bits writes to it:
  in both modes it had been bound to no variable, so what the reader typed
  was lost, and the page stopped once the number passed 64 bits.
- A frame's column names are quoted wherever they reach a database: one
  from a loaded file's header had gone into Postgres's `COPY` as it stood,
  where it could run a program on the server.
- A build asks ClickHouse what a statement answers without running it: the
  server had run its scalar subqueries, at every check. The question ends
  after half a minute, and with the build; the server had gone on after a
  build was stopped, and had been asked again after ten minutes. The cells
  are then typed from what it answered last, and the build says so.
- A Postgres statement that takes over 30 seconds, and a ClickHouse one over
  ten minutes, had failed and run a second time. An exception ClickHouse
  sends after an answer's first rows is the statement's failure; a moment or
  a UUID out of its type's range is refused, where another had been written.
- `crow check --record-fixtures` runs no statement that writes: one after a
  `WITH` or a comment had written to the real database.
- A SQLite table is made anew from its own statement, and loses nothing the
  program does not declare. An empty one that lacked a key or a `NOT NULL`
  column had lost its own columns, its `UNIQUE`, `CHECK` and foreign keys,
  its indexes and triggers and the number its next row takes. The draft of
  `crow db diff` for a column of another kind, applied as it was given, had
  lost those and the rows of every table that refers to this one, and could
  not be applied at all where the table lacked a column too.
- `crow fix` moves a lost update into its `UPDATE` only where that writes
  the same number. One worked out in a branch, from a variable changed
  since, from another row or once for many writes had become another
  balance, and the check then said the hazard was gone.
- `crow check --db postgres://…` checks (it had said that no driver was
  there). A database out of reach is told with why, and takes no finding
  away that needs none; a `pg_dump` read as a schema is read to its end, and
  the rows it copies, a child table's columns and a sequence are no longer
  taken for mistakes of the program.
- Postgres: a connection that a batch left in a failed transaction is let
  go (it had refused every statement given to it after), a server's message
  that begins with `cancelled` is the statement's own failure, and
  `describe` inside a transaction asks on the transaction's connection (with
  a pool of one it had waited for itself for good). Two databases in
  memory, one opened as the other was let go inside a transaction, are two.
- A handler that stops leaves nothing in the database: a `WITH … INSERT`,
  half a refused frame and the rows a transaction inside another wrote had
  stayed, and rows read `FOR UPDATE` were let go as they were read. A
  Postgres `COMMIT` answered with `ROLLBACK` had passed for done.
- A page reads again what a statement wrote, however it names the table:
  `REPLACE INTO`, `INSERT OR IGNORE`, `main.t`, a second table of a `FROM`.
- A statement's parameters may be a list the program holds, compiled as
  interpreted (parity 611); what `transact` hands its function takes every
  statement the connection takes (parity 610). A SQLite column of a kind of
  its own keeps each value as its own: 10, 10.5, 11 had read 10, 0, 11
  (parity 612). A `?` in a comment, a quoted name or a dollar-quoted text is
  no parameter.
- `crow check --db` and `crow fix` read a statement as SQL, its comments,
  quoted names and joins: of 17 findings on such statements 16 had been
  false, and `crow fix` had written an index for half a condition.
- A whole number grows wherever it is carried round. The compiler keeps an
  int in 64 bits only where it can show it stays there, and it had thought
  that shown of a number grown in a loop another variable leaves, handed to
  a function and taken back through a record, a list or a recursion, read
  from a frame's column, a map's keys or a function's answer, written
  through a field that holds a record or none, kept by the memory module
  between calls, or worked out in a loop over a long range that a `return`
  leaves: both modes stopped, or the compiled program alone (parity 632,
  633, 659). A large one keeps every digit in a map read with a
  dot, in a list written down through a variable, summed twice, divided or
  rounded, and beside a column, a list, a vector or a matrix (parity 635,
  637, 638). A computed one past 2^53 in a list written down as a vector
  still stops where the list is made.
- Compiled, what an operator, a call, an index or a write reads is computed
  from the left, once, as interpreted: a number beside a tensor or a
  moment, an index into what a call answers, the value of `m[k][0] = v`
  before its place (parity 626, 627). A query's parameter that can fail is
  computed once (it had been computed for its check, its value and each
  piece of its failure), and `revise` computes the name and the record
  before what it hands on (parity 647).
- Compiled, a parsed value is compared whole with a list, a map or a record
  the program built, and two parsed whole numbers past 2^53 to their last
  digit (parity 629). A record holding a moment is compared and encoded,
  one holding NaN or a failed value equals nothing, itself included, in
  both modes, and a map of whole numbers equals a map of the floats of the
  same value (parity 639). A parsed `2` equals a parsed `2.0` in a record's
  field too, and `3 in ids` of a response's ids builds (parity 660).
- Compiled, the key of a right or an outer join whose sides have keys of
  two kinds is of both (ints and floats are floats, any other two text): a
  right row's 3.5 had been read as 3, and one of `x9` had stopped the
  program. A join whose kind the program works out (`join[a, b, 'k', how]`)
  may be any of the kinds: it had been read as an inner one, so the cells an
  outer one leaves missing were not looked for, in both modes (parity 656).
- Compiled, a cell holding NaN or an infinity in a column of a loaded file
  is the float it is where nothing tells the compiler the column's kind; it
  had been no value at all (parity 640).
- A handler called for its value answers what it returns, and an early
  `return` of a value leaves what the handler wrote landed: compiled,
  neither had built (served 70).
- Programs that ran interpreted and did not build compiled: text holding a
  character that turns the writing direction (parity 625), a local or a
  record's field compared in an `assert` and read after it (630), a
  collecting loop that writes its variable (634), a record made inside a
  condition (636), a tensor that can fail handed where another call hands a
  matrix (641), a matrix's row compared inside a loop (643), a shape or a
  mask inside a function `grad` differentiates (644), a list holding a
  parsed whole number handed to a gradient or through a function value
  (645), and a record called as one of Rust's own types or crates, `bool`
  or `std` (646).
- `sys.byte[b, i]` reads one byte where it lies. Interpreted, each read had
  copied the whole buffer twice, so reading a file byte by byte took the
  square of its length.
- A number's input takes any digits where its variable holds no whole
  number: a price field showing 4.11 had named no step, and the browser
  never sent a form holding 4.25 (served 71).
- What a reader types lands only where its variable can hold it, in both
  modes: interpreted, an exact number's field cleared had made the number a
  text, and the page an error from then on, a reload included. A whole
  number past 64 bits typed into a variable that grows keeps its digits,
  and a page's path that its variable cannot hold is not found (served 78).
- A compiled page's handler that takes an exact number, a parsed value or a
  whole number that grows can be clicked; it had been told as unknown.
- CSV: a cell in quotes may hold a line break, as `save` writes one; a
  byte order mark, a file of a header alone and lines ended by a bare
  return are read; a column empty in its first hundred rows is typed by
  its cells; `csv[path]` reads quotes as `frame.load` does; blanks at a
  cell's ends, a row whose one cell is missing and a lone column without a
  name survive `save`.
- Parquet: a time before 1970 keeps its millisecond, and a file with a
  column of nothing but missing cells, or a category of numbers or
  moments, loads.
- ClickHouse: a damaged answer ends (it could be read without end), and a
  time before 1970 is read whole.
- `cp` of a file onto itself keeps it (it had emptied it).
- `chart.sma`, `chart.rolling_sum` and a trailing `chart.vwap` forget a
  value that has left the window. A window's total is pandas's to the last
  digit, and the exact one where a number far larger than the others had
  taken its digits along. A window's `first` and `last` take one pass.
- A float of 2^63 and past shows its own digits in a frame, in `fmt` and
  in an encoded list; a frame's wide cells are measured in characters.
- `math`'s p-values, `gammainc` and `betainc` are right for large
  parameters, and end; `bessel`, `choose`, `magnitude`, `hamming` and
  `hanning` are right at their extremes. `where` over no numbers keeps its
  shape, and `pinv` and `topk` have their answers' shapes. A decimal's
  functions read every digit, and it rounds once.
- `grad`: a power's slope at 0 is a number, an element not taken gets 0,
  `stack` of a literal list works, and a loop of reads takes linear time.
- On the GPU, `%` is exact, and `sin`, `cos`, `tan`, `sinh` and `tanh` keep
  their digits; a loop nested in `cpu[n]` keeps n.
- A compiled page's `later[f]` is a transaction of its own, as the spec
  and the interpreter have it: work that stops lands nothing and says so
  (it had landed what it wrote before the stop, in silence), and its
  notice, its download and its sign-in reach the page. Work a page's
  `init` schedules lands on that page (it had run, and what it wrote was
  dropped). Scheduled work recurses as deep as a handler does; a recursion
  that works in a click had overflowed its thread's stack and ended the
  server (served 60; crow_web's `a_schedule_lands_whole_or_not_at_all`,
  `what_an_init_schedules_lands`, `a_schedule_recurses_as_deep_as_a_handler`).
  Interpreted, one that stopped had taken the handler's own writes with it,
  and a sign-out followed by any schedule had signed nobody out (served 79).
  Two functions that schedule each other end with their page.
- A script's and a route's ended `later` runs are let go; each had been
  kept, with its thread, until the program ended.
- A compiled handler that fails outright (a key its map lacks) rolls its
  database transaction back. It had left it open: on SQLite the next
  handler's write waited five seconds and was lost.
- What a page sent is done though its socket closes: a click sent as the
  tab went away, and the clicks waiting behind a slow handler, had been
  dropped. A tab that reloads while a handler runs, or that lost its
  network, takes its session as it stands; it had been given a new one.
- `serve[…, keep = true]` keeps a session from when its page was last
  open, not from its last click, and files no tab came back for are
  removed after twenty minutes. The files are their owner's alone: any
  account of the machine had been able to read who was signed in, and the
  token that takes the session. A copy of a tab leaves the first tab's.
- A notice shows from the moment its handler's work lands: one of work that
  took over four seconds had faded before it was drawn.
- What a page may leave waiting behind a handler at work has a bound, 16 MB
  (one client had filled the memory, and the log with it), and what a page
  is refused is logged on one line, its start alone, a hundred times at
  most.
- Each of a page's polled sources is asked on its own time, beside the
  page. A source of 3 s beside one of 2 s had been asked every 6 s, a slow
  one had kept every click waiting, and one of 0 or 0.5 s had ended the
  page's connection. A server that refuses (a 500) answers no rows; its
  body had been read as data. The reader is told when a source starts to
  fail; the log alone had said it, beside a page of old rows.
- A field bound to a number keeps the number when `nan`, `inf` or `1e999`
  is typed; the page had shown an error from then on.
- An upload's files are removed however its request ends: a body cut short
  and a client that left had each left theirs on the disk.
- A route's handler is given a header holding text beyond ASCII (it had
  come empty) and every value of a repeated one (only the last had come).
- An open stream holds none of the threads that handlers run on; with as
  many streams open as threads, nothing else had been answered.
- A preflight names the headers it was asked for, so a page on another
  site can send `Authorization`.
- A table row's key reaches its handler as the cell holds it (`C:\temp`
  had come with a tab in it), a column holding NaN sorts, NaN last, and a
  percent that rounds to zero shows no minus.
- A chart draws around a missing value (a candle without one had written
  `NaN` into the drawing), its value labels tell its lines apart, its time
  axis goes by the calendar whatever it spans (a year of days had shown 365
  labels), a point alone between two gaps shows, and volumes under one
  fill their strip.
- `markdown`: footnotes count on past a heading or a code block, a
  heading's own link works, and every heading has an id.
- `web.mail`: a line break in a subject or an address is refused; it had
  let a form's text add headers, or send a whole other message. A server
  whose replies are codes alone is understood (it had waited 30 s and
  failed), and a lone carriage return, a line over 998 characters and a
  long subject beyond ASCII are written as SMTP carries them.
- Two programs run at once in one folder are each their own; `crow build`
  leaves a running program its file (macOS had ended every later start of
  it); `crow stop book` ends only this project's book.
- A derivation follows facts read or written by item or field
  (`prices['a']`, `rows[0].at = 5`): a page had gone on showing the value
  from before the write.
- `crow check` runs no function that acts through a string, tells changes
  in names that differ only in capitals or punctuation, and follows a body
  of many `if`s in one walk (twenty had taken it past 2 GB).
- `crow fmt` keeps a line in its block whatever it is indented with, and
  keeps drawn rules and a string's carriage returns.
- `crow install` run by a git hook leaves the reader's repository alone;
  a version not taken asks for no dependency, and keeps none at a version
  that it alone asked for; a fetch that fails leaves nothing of itself, and
  the version installed before it; and `install --update` of a name no
  dependency has says so.
- A full disk empties no file: `crow fmt`, `crow fix`, what `crow check`
  applies and `crow.lock` are written beside the file and moved into its
  place. A program had been left with nothing in it.
- `crow new "$NAME"` with nothing in `NAME` is refused, as `crow new` alone
  is: it had written its files over the program in the folder it ran in.
- The language server's rename keeps the program's meaning, and its
  positions are right past an emoji.
- `crow check --self` holds its cases to the spec's answers again where
  the `python3` on the path has no numpy. `tests/self/reference.py`
  stopped at its first use of numpy that did not ask whether numpy was
  there (ten of math's rows: `numpy.diag(_matrix(x))` reads `numpy.diag`
  before `_matrix` asks), and the check passed anyway, one line in the
  middle of its report saying so. On a Mac where Homebrew's Python 3.15
  came first on the path, that lasted from 2026-11-20 to 2026-12-19. A
  library the reference's Python lacks now skips only the cases that need
  it, and the run's last lines name each missing library and how many
  cases were skipped for it. The reference is asked of the first
  `python3` on the path that has numpy (`CROW_SELF_PYTHON` still names
  another), and a reference that cannot run at all (no Python, or a
  script that stops) fails the check, the reason its last line. Unit
  tests `a_reference_without_numpy_answers_the_rest`,
  `the_reference_is_asked_of_a_python_with_numpy` and
  `a_reference_that_cannot_run_fails_the_check`.
- A top-level variable named like one of the program's functions is
  refused whatever the program's packages import. A package that imported `sys`
  had switched the check off for every program using it, and a variable
  so named handed to the package was an internal error ("the lowered
  program disagrees with itself"; Raven's flow example). Inside functions
  the check reads as before, parameters included
  (tests/function_named_variable_beside_package.rs).
- `describe` answers a function's comment as text: backticks in it (a
  comment quoting a call) had been read as the program's own code, in the
  scope of the function describing it (parity 549).
- A package's main file, read alone as a part of its own example, no
  longer lends its functions' comments to the example's functions of the
  same name: Raven's flow example's own `work` had been described with
  the package's comment on its `work`, and refused ("'work' takes no named
  arguments") (tests/package_own_example.rs).
- A record's field holding a list of functions may hold one group's in
  one record and another group's in another (Raven's actions: a desk's
  rules from its tests and from its example); it had been refused as "a
  field holds one kind" (parity 546).
- A loop over a record's list of functions that hands each item on to a
  function builds compiled; the item had been handed as a borrow where
  the function takes it owned, E0308 (parity 547).
- A package imported by its own name from its own directory (its
  example) no longer has its tests' calls type the example's functions:
  a test's helper named in a group had been "undefined" (Raven's
  context, actions and evals examples; tests/package_own_example.rs).
- An empty map whose values are read by a key and met by a number holds
  numbers, as a list's items met by one do: a `map[]` nothing set had
  been a map of text compiled, and `load lt limits[t]` did not build,
  `i64 < String` (Raven's flow, a runtime's tenant limits; parity 548).

- A select whose options a render renames in place shows the program's
  choice: Myna's Settings lists the themes with the one kept first and
  empties the choice after a pick, and the select, still focused, went on
  showing the option at the old place (System picked, the page drawn in
  System, the select showing Light). The page's loader unmarked the one
  option a change touched, which moves nothing when it is not the one
  shown, so the select kept its old index; it now sets the select itself
  to the option the render marks, else its first, whenever the select
  takes the server's value (an echo of the reader's own pick still never
  moves it). The loader's browser test
  `a_focused_select_shows_the_choice_its_program_made`.
- A focused field shows the value its program set: a form its own submit
  cleared (`name = ''` after Enter) had kept showing what was typed, so
  the page and the program disagreed until the variable changed again,
  and the next Enter sent the empty name the field did not show (met on a
  number field bound to a count, a row written with 0 while the field
  showed 4). The page now numbers each message a bound input sends, as it
  numbered clicks, and a value the server sends the input with the focus
  is the program's, and shown, when the server has answered every message
  the page sent for that input, the value moved from what the last render
  put there, and the reader typed nothing the server was not sent; else it
  is an echo of typing still on its way and the reader's text stays, as
  before. Where the program's value replaces the text, the caret goes to
  its end. It holds for a whole page, for changes and for a values turn,
  in a text field, a number field, a textarea and a select (served 53; the
  loader's browser tests `a_focused_field_takes_the_value_its_program_set`
  and `the_browser_applies_values`). A disabled button looks it: faded,
  with a cursor that says no, and no hover (it had looked pressable).

- A training loop on the GPU keeps its speed, a batch of matrix products
  is one run of the kernel, and positions the GPU cannot count are
  refused (2026-11-17, found training a model of 870,000 parameters,
  whose step took 1.7 s on the GPU against 1 s on the CPU and gave another
  loss): an uploaded buffer let go is freed, where it had been kept in the
  pool no upload takes from, so every step left more buffers alive and
  each batch of operations sent paid for all of them (250 steps had gone
  from 90 s to 320 s); `*` of batches multiplies every item in one run of
  the kernel, an item to a layer of its grid, where each item had been a
  run of its own and a copy into the answer; numbers read one at a time
  out of a buffer too large to keep whole are read from blocks of 65,536
  fetched once (sixteen kept), where each had been a round trip; and
  positions held on the GPU that read a tensor of more than 16,777,216
  numbers stop the program, saying so — a 32-bit float counts no further,
  and a gather out of a table of 49 million numbers had read the rows
  beside the ones asked for, silently. The model's step: 0.11 s, the same
  over 2,000 steps, with the CPU's loss.
- A function that can fail and returns a tensor on two paths answers the
  value on each, compiled: where one path's tensor had its shape known
  differently from the function's answer (a matrix on one, a tensor of no
  stated rank on the other), the compiled program handed on only whether
  it had failed and the caller got an empty tensor, where the interpreter
  answered the value (pie's `bert.sentence`; parity 539).
- A function a part writes into its own record is typed by the call a
  program importing the part makes through the record's field, as the
  same lines in one file are: a part making its nodes with its own
  `same` (`N[name, same, kids]`) and calling through the field
  (`n.f[d]`) only in a function the program calls had been refused
  before the program ran, in both modes (`` `same` is handed as a value,
  and nothing types its parameters ``), since the part, validated alone,
  has none of the program's calls. So had a function the part hands to
  one of its own that only the program calls (`apply[double, x]`). A
  program that leaves such a function untyped is still refused, at the
  part's line, whether it reaches that line or not, as in one file.
  (Lory's gui.co had called its default painter by name once to pass.)
- A record made with another kind than its field holds is refused
  naming both kinds, in both modes: a record by its struct, and a
  function by what it takes or answers where the two differ
  (`Node's field 'painter' holds a function answering a number, and
  this one answers text`; `… holds a function taking a number, and this
  one takes text`). It had said `holds a function, and this is a
  function` and `holds a record, and this is a record`, naming neither
  (errors k67, k68, k69).
- A record's field of functions holds one answering a value that can
  fail beside one answering the value, in both modes, as a variable and
  a parameter do: the plain one answers the failure too. A node made with
  Lory's own painter and with a program's painter whose drawing can fail
  had been refused or not by the order inference met the two (`gui.Node's
  field 'painter' holds a function, and this is a function`) (parity 530).
- A row of numbers that can fail and that nothing typed yet, pushed onto
  a matrix, is read as the push takes it, as a row nothing typed is, in
  both modes: in a function nothing calls, and in a test of a program
  that leaves it out (Lory's pass, whose canvas no test made), it had
  been refused as `a list whose items can fail`, and the IR's check had
  called the program a bug in Crow (parity 531).
- Compiled, `x in xs` where the list's items can fail no longer moves `x`
  (a text, a list, a record) into the result it is met as: the word read
  after the question had made the program refuse to build (E0382). Parity
  536.
- Compiled, `a and b and c` where `b` is read from a value that can fail
  (its refusal waits for `a`, so the lowering holds the chain's steps in
  locals) builds: its last step, two plain truths, was written as a plain
  truth where a result was asked (E0308). Parity 537.
- Three faults a real app found in kept views and live values (finchdash,
  2026-11-16; one-view-design.md §7). A derivation brought up to date
  inside a view's run no longer counts what it reads among the view's
  reads, in both modes: a view that reads `d` depends on `d`'s version
  alone, so a text over a derivation of another (`words` over `secs`) is
  a binding, and a tick that moves `d`'s inputs and not `d` runs no view (`CrowLiveState::deriving`). A compiled view
  handed a node for a parameter it only places (an element's child, its
  answer, a local it may give another node, or handed on to such a view)
  holds the node, not its markup, as
  the interpreter does: a page handed whole to a view that frames it
  (finchdash's to Myna's `workbench.screen`) had lost its bindings and
  kept views inside the markup, so a clock shown only in bindings stood
  still on the compiled page, and under `CROW_VIEW_CACHE=check` a date
  field written with `__field:` showed its old value in the kept node.
  Such a view is no longer keyed by its node's markup, as the interpreter
  keys none handed a node.
- A web build in a headset's immersive session focuses no field of the
  page: `keyboard('open')` asks for nothing while a session runs, and a
  focus held as one starts is let go. Meta's browser raised its own
  keyboard over the drawing's for a focused field, and its typing never
  reached the program (one-view-design.md, "Phase 4, after the second
  headset run"). Outside a session a desk's keys type as before. In the
  same run Lory's drawn page gained panels moved by a controller's grip
  or a handle, nodes kept by key, a change's work spread over three
  frames with an honest `@shown` measure, and `drawn_press` and
  `drawn_type` for runs with nobody in the headset.
- A compiled view that grows a list of nodes with `push` and places it
  builds (`expected String, found Node`), and shows what the interpreter
  shows. A list of text a node is pushed onto, or a loop collects text and
  nodes into, is text in both modes: its markup shows escaped, as the
  compiled page showed it; the interpreter had placed it as markup.
- A `pre` or a `textarea` whose text opens with a newline keeps it
  interpreted, as compiled: the browser drops the first newline there,
  and the interpreter's page had lost it.
- A computed class joins a compiled element's own where the layout table
  puts it, as interpreted (`row[…, class = c, surface = 'card']` is
  `row x card`; compiled, it had been `row card x`).
- A compiled `table` of a frame keeps its other options (`class`, `id`,
  layout), as interpreted; they had been dropped.
- A text given as a handler (`click = 'inc'`) wires nothing compiled, as
  interpreted; the compiled page had wired it.
- An icon the set lacks stops a compiled render with the interpreter's
  reason; the compiled page had shown `error: …` in its place.
- A compiled view outside a served page that holds a handler (`click =
  f`, `click = f[3]`) builds; it had not (`a held call … outside an event
  attribute`).
- A page's `title` and `meta` leave its body interpreted as compiled
  where the browser would repair the page's markup: the interpreter's
  page had been markup, and such a page had kept them in its body.
- A later session a test opens on the compiled program starts where the
  first did, as the interpreter's does: it had started from the facts
  the session before had moved to.
- A page a function registers with `url = […]` builds compiled: the
  queued registration had bound the list, and an empty one had no type
  (E0282; served 37).
- A page or a route a function registers (`fn pages[]` calling
  `page['/', code.render, …]`, as Myna's workbench does) is served
  compiled as interpreted: the function had named the app and the state
  main holds, and the program did not build (`cannot find value
  __crow_state`), so finchdash ran interpreted alone (served 35, 36).
- In a ui program, a function only the top level calls keeps its own
  names, and a view's assignment of a top-level name is its own local:
  each had written the top level's name interpreted and, compiled,
  assigned a name it never bound (Lory's site, `cannot find value n`;
  parity 530).
- A fact computed from what reads alone — a function of the program's,
  another fact, a map's item — is declared for a test's session as for
  the served page's: a handler that wrote one found no such name in a
  test (`undefined variable 'a'`). A computed fact whose value writes
  stays top-level code a test never runs (tests/computed_fact_harness.co).
  A fact's declared value that calls a function lending its parameters
  builds compiled (it had handed them by value, E0308).
- A form's submit button shows it is working while its handler runs, as
  a clicked button does: the form renders `aria-busy`, the buttons that
  submit it `disabled` and `aria-busy`, and the page marks the button
  the moment the form is submitted until its answer arrives.
- A map of a frame's columns encodes each as the list of its cells
  compiled, as interpreted (it had not built: finchdash's charts; parity
  531).

- A method written in square brackets is refused before the program
  runs, in both modes: a function's name read as a value's — the
  program's, a builtin's, a module's — is told the call it means
  (`xs.total[] is total[xs]: a function takes its value first`,
  `s.upper[]`, `n.abs[]`, `xs.sum[2]`), and a name the value has no field
  of is told so (`numbers has no field 'nosuch'`). The call had passed
  every check, stopped the interpreter as it ran ("numarray has no
  property 'total'") and not built compiled.
- A module's function that has options, called through the module's
  name in a file that does not import it, is told the import, as any
  other is: `frame.window[d, 2]` without `use frame` had been told the
  arguments a window takes.
- A program's own name spelled like a name the compiler makes is the
  program's: `fn _io_lines` beside `use io` had been io's `lines` as
  well, and stopped as a bug in Crow ("the lowered program disagrees
  with itself"); `fn f__2` beside a function `f` called at two signatures
  had taken the place of `f`'s second copy, and been refused as it. A
  standard module's functions are inlined under their prefix and name
  joined by `··` (`_io··lines`) and a copy per signature under its name
  and number joined by `·` (`f·2`), marks no name a program writes
  holds; `views/sim.co`'s test `t` and `views_sim.co`'s are two
  scenarios of the baseline, where they had been one.
- A program's own name spelled like another name the compiler makes is
  the program's, in both modes: `x__s2` had been renamed to `x` with a
  block's later variable `x` (`x + x__s2` read `x` twice), a parameter
  `_t1` had been overwritten by the lowering's first temporary,
  `xs__then1` beside a `then` chain on `xs` had been refused as the
  chain's step, and a function's parameters `_prop_0`, `s__known` and
  `p__v` had not built compiled, where they ran interpreted; a parameter
  `parts__count` beside a text built piece by piece had answered the
  builder's count compiled (`a-b 2` for `a-b 7`). The names the compiler
  makes of a program's hold the parts' mark (`x·2`, `xs·then·1`, and the
  compiled program's `_prop_0·`, `s·known·`), and the ones it makes of
  its own begin with two underscores (`__t1`).
- A tensor's numbers raised to a number a program names `x` are raised
  to it compiled, as interpreted: `t .^ x` had raised each number to
  itself (`[1, 4, 27]` for `[1, 4, 9]`), the compiled program naming
  each number `x` while it computed the power, once for each number.
- Names assigned together (`a, b = x, y`) are each given their value as
  an assignment of one alone gives it. `trail, unit = last.a[0],
  last.b[0]` of a parsed value, into a float and a text, had been refused
  before the program ran as a bug in Crow ("the lowered program
  disagrees with itself"), in a handler writing facts too (finch's
  sessions), where each assignment alone reads the value as the
  variable's kind; and `x, y = 'a', 2` of an int `x`, or a swap of an int
  and a text, had been refused so where `x = 'a'` is refused as the
  program's: `cannot reassign 'x' from int to str`.
- A part's reach in `crow check` holds every one of its functions
  again, one only the part's own tests call too (crow-check.md says so
  now): since 0.8.0 the program lowered only the parts' functions it
  reaches, and Raven's model-as-judge, which only its evals call,
  reached `nothing` where its baseline said `network, process`. A
  package under `crow_modules/` reaches what the program reaches of it.
- A page keeps a mouse's pointer in a frame's `pointers` when its button
  is let go, not down, as the mouse is still over the drawing, and lets
  it go when the mouse leaves. It had gone at the release (and stayed
  where the mouse left by), so a frame after a click had no pointer until
  the mouse moved: Lory's hover and the pointer's shape over a control
  dropped (`pointer`, then `default`, then `pointer` once moved), and a
  press released within one frame — a quick click, a trackpad's tap —
  left a program nothing to aim from (Myna's runs in 3D missed it). A
  touch's or a pen's pointer still goes when it is lifted, and a test's
  `give` follows the same rule.
- What `crow setup` fetches is said at its size: about 270 MB, the
  toolchain about 220 and the runtime about 50 (203 and 51 MB on a Mac,
  233 and 51 on Linux), where `crow setup`, a run with no compiler and
  the getting-started chapter had said 175, 150 and 43. 0.9.0's toolchain
  holds the browser's standard library too (33 MB), and its runtime grew
  by a sixth.
- A program's own name spelled as a part's was once inlined is the
  program's: `fn greet_loud` beside `use greet` had been refused in the
  package's file ("'loud' is declared twice", then "undefined variable
  'n'"), a record `lib_greet_Greeting` had taken the place of
  `lib/greet.co`'s `Greeting`, and `views/home.co` beside `views_home.co`
  had been one prefix. A qualified name reaches a part only through the
  file's own import: `greet.loud[5]` with no `use greet` had called the
  program's `fn greet_loud`, and `greet.count` beside `greet_count = 7`
  stopped as a bug in Crow; both are refused as names nothing declares.
  A message names a part's declaration as the program spells it
  (`'g.loud' expects 1 argument, got 2` under `use greet as g`),
  underlining the call where it had underlined the line.
  The editor completes a part's function as the program calls it
  (`calc.total[x]`, where it had offered `lib_calc_total[x__lib_calc]`),
  and its outline is the document's own declarations.
- A call with a named argument is told what is wrong with its name
  before what is wrong with its arguments. `magpie.batch[d, f, by =
  ['item']]` in a file lacking `use magpie` had been told
  "magpie.batch[…] takes no named arguments", and a slip in a function's
  name, `sortd[xs, desc = true]`, "'sortd' takes no named arguments";
  each is refused as the same call without the names is: `undefined
  module or variable 'magpie'`, `undefined function 'sortd' — did you
  mean 'sort'?`. A name that is something and takes none — a builtin
  with no named parameters, a value holding a function — is told so, as
  it was.
- `crow check` knows a module's constants as names its import makes:
  `nan`, `inf`, `pi` and `e` read under `use math` had each been
  reported as an undefined variable (`_numbers_of uses undefined
  variable 'nan'`), though both modes and every build run them. The
  check had counted a module's functions and not its constants.
- A file a package reaches outside itself — through a link in the
  package's own `crow_modules/`, or in the `crow_modules/` beside it,
  where `crow install` puts a package's dependencies — is named by its
  path from the program's root in `crow check`'s reach, the baseline's
  keys and the findings placed in it
  (`crow_modules/window/crow_modules/lory/gui.co`). The machine's
  absolute path had been joined to the package's name
  (`crow_modules/window//Users/…/lory/gui.co`). An app holding such a
  part reports the old reach as removed until it is accepted once
  (`crow check`, then `a`).
- `crow install` takes one folder spelled two ways for one source: a
  project naming `../../packages/lory` beside a package that names its
  own `../lory` had been refused (`lory is wanted at two sources`), the
  two spellings compared as text. A local path is compared by the
  folder it names, its links followed; two folders are still refused.
- `crow check`'s edge cases and determinism probe call a function as
  `crow run` lowers it — the whole program, its top level and tests
  included — with values of the types that lowering gives its
  parameters, and a vector of floats as one. They had lowered the
  declarations alone, so a function that only a test or the top level
  calls had a body typed by nothing; handed the check's own guess at its
  types, it had stopped as a bug in Crow (`nice crashes on nice[1] —
  internal error: an int met a float in 'pow' without a conversion`:
  Lory's `nice`, `ticks`, `_mod`, `_unit`, `sphere`, Kite's `plot_of`).
  A function whose lowering leaves a parameter untyped is not probed.
- Only a program that holds state has handlers (spec, Function Scope):
  a script's function assigning a name its top level assigns binds a
  local of its own, and is no longer reported as "a handler nobody can
  reach" (Lory's examples: `played`, `count_of`, `made`, `aimed`,
  `framed`). A helper the top level calls is reached by that call; in a
  ui program, a function that writes a fact and that nothing wires and
  nothing calls is still reported. A script's baseline from an earlier
  check reports its `handler …` entries removed and its `fact …`
  entries' writers changed, once, until accepted (`crow check`, then
  `a`).
- In a program that holds state, `crow check` counts a function's
  assignment to a fact as the fact's write whatever calls the function,
  as the lowering stores it: a helper only the top level calls to set a
  fact had been told `say has unused variable 'status'`, since only
  views, handlers, derivations and what they call were counted as
  writing state. A helper's own local that nothing reads is still
  reported, and so is a script's function's local named like its top
  level's variable.
- `crow check` keeps a function's snapshot under the file that declares
  it, `.crow/snapshots/<file>/<function>.snap` (the file's path from the
  folder the check runs in, named as the baseline names an entry:
  `packages/lory/gui.co`'s `_fresh` in `packages-lory-gui/_fresh.snap`),
  so two files' functions of one name never meet. Kept under the name
  alone, Lory's main.co, gui.co and plot.co, checked in turn from one
  folder, had each met the `_fresh` checked before it and reported
  "_fresh behavior changed". A snapshot kept the old way
  (`.crow/snapshots/<function>.snap`) is not read, since it cannot say
  whose function it held: the first check after the upgrade records each
  function's answers afresh, reports none of them changed, and removes
  the old file of each name it records. A function the REPL defines is
  declared in no file, and its answers are kept nowhere.

## v0.9.0 — 2026-11-08

The numbers beyond the language, and what calls a language model, leave
Crow for repositories of their own. Pie (github.com/agncrow/pie) holds the
networks, the statistics and the models, each held to the library it
follows: PyTorch in float64, scipy, scikit-learn. Raven
(github.com/agncrow/raven) holds llm, mcp and the agents. Crow keeps the
tensor and the frame, their kernels, the GPU and `grad`. A program builds
for the browser, and a network trained under `gpu[]` stays on the GPU.

### Breaking

- `use math.stats` and `use math.nn` are gone, and so are the packages
  under `packages/` (gpt, models, optimize, symbolic, graph, retrieval,
  vectors) and the RAG example: they are the pie repository's now
  (github.com/agncrow/pie), each a package a program installs and calls
  qualified — `deps = map[nn = 'github.com/agncrow/pie/packages/nn@v0.1.0']`,
  then `nn.relu[x]`; `stats.anova` takes its groups as one list. The
  market package moved to finch. Crow keeps the tensor and the frame,
  their kernels, and `grad`.
- `use llm` and `use mcp` are no longer standard modules. They are the
  packages of Raven (github.com/agncrow/raven), installed as any
  dependency (`deps = map[llm = 'github.com/agncrow/raven/packages/llm@v0.1.0']`
  brings mcp with it) and called qualified (`llm.act[…]`,
  `mcp.server[…]`). The agent and RAG examples, the design notes and the
  packages' tests moved with them. Crow keeps the `sys` layer they stand
  on: `describe` and `apply`, `request`, sockets and processes.
- A package's top-level name that begins with one underscore is the
  package's own, as a standard module's helper is: a file outside the
  package that names it is refused, and told to call what the package
  exports.
- `qr[a]` of a tall matrix answers the reduced Q, as numpy's does by
  default: an m × n Q beside an n × n R, whose product is the matrix. The
  full m × m Q had not multiplied with R.
- Under `gpu[]`, more runs on the GPU, in f32. A tensor made of a list or
  of a frame's columns had stayed on the CPU, and so had every operation
  meeting a view or two shapes that broadcast, so their answers had been
  f64's. A program that writes no `gpu[]` answers the CPU's digits as
  before.

### Added

- `crow build --target web` builds a program for the browser: wasm32,
  with `crow.js` and `index.html` beside it. The page draws with WebGL2
  through `sys.paint`, and `sys.frames` hands the program each frame's
  input, text and controllers, and whether a headset can be entered (Lory,
  a graphics engine written in Crow, stands on it).
- Under `gpu[]`, what is computed from a tensor on the GPU stays there:
  - every element-wise operator and function, over two shapes that
    broadcast;
  - a view, read through its strides;
  - the matrix product, which reads a transposed weight where it lies;
  - the reductions along an axis, a gather by positions, an extreme's
    places;
  - `grad`'s backward pass.

  So a network trained under `gpu[]` stays on the GPU from its parameters
  to its optimizer's step. Kernels compile once, up to 64 operations go
  in one pass, and a buffer let go is kept for the next tensor of its
  size. The specification says when the GPU pays: a small model trains
  faster on the CPU.
- `grad` differentiates what a network written in Crow reads:
  - a tensor's numbers at a tensor of positions, summed where a position
    is read twice;
  - a collecting loop, run in order;
  - a mask and `where`'s two sides, `stack`, `log1p` and `expm1`;
  - a list of traced values made a tensor;
  - a list or a record that holds traced tensors;
  - a draw inside the function.

  What carries no derivative (sizes, positions, constants) meets any
  builtin there, and `log` inside the function prints.

### Fixed

- A misuse of what a program hands a package's function is refused at
  the program's line, naming the function as the program calls it
  (`in greet.loud: upper[] takes text, got an int`), where it had been
  placed in the package's file. A slip no call of the program's makes —
  a name nothing declares, a reserved name given a variable, a function
  of a module the package does not import — stays in the package's file,
  at its line.
- A part is held to the reserved names of its own imports alone, not to
  those of what a part it imports imports. A refusal of the entry's call
  of a part's function names the function and its parameters as the
  entry writes them (`'tools.greet' has no parameter named 'nam'`).
- A function's kinds are its calls' wherever a call by name stands: a
  `describe` or an `apply` written above the function's call had typed
  its parameters by the body's guess, so a tool taking a record was
  described as taking a parsed value.
- `args[]` answers the words after the source file whatever crow's
  binary is named. A crow under another name had answered its own
  arguments too, interpreted.
- Records. A field a function keeps, with its answer written back, is
  taken where it lies rather than copied: `c.verts = quad[c.verts, …]`
  had copied every vertex drawn before each box, a frame a second
  compiled. A record handed whole to a function that keeps it is handed,
  and a lent record kept in a field is copied there. A field or an item
  given the answer of a function that answers nothing is refused.
- Values that can fail. One lands as its payload in a parameter, and in
  a top-level variable whose first value could not fail. An int that can
  fail widens to a float.
- Numbers.
  - A JSON number reads as the float its digits name.
  - A sine and a cosine are each their own libm call, so no build fuses
    them into one that rounds differently.
  - A NaN survives `max` and `min` along an axis on the GPU.
  - On the GPU, `asin`, `acos`, `atan` and `atan2` are computed from
    arithmetic alone, to about two of f32's last digits on every device.
    A driver's own had differed by device: lavapipe's `asin` of -0.9 had
    been 3.5e-4 off.
- Types.
  - A tensor whose rank no type states reaches the copy of a function of
    its own rank, or stops naming the ranks the copies hold.
  - A list made as `[]` takes the kind its items are later met or pushed
    with, in a local, a field, or the parameter of the function that
    makes the record.
  - A list no line of the program ever gives an item holds no value ever,
    in both modes: a loop over it runs no rounds, a collecting loop over
    it is the list of no items, an index into it stops past its end, and
    code that would read an item never runs, so it is held to no kind. A
    chart given no overlays had been refused (`text has no field
    'styles'`), a record's list field filled only by code no call reaches
    had not built compiled, and a loop over an item of such a list had
    been refused (`… has no kind to walk`).
  - A value walked by reference is encoded as itself.
  - A part's alias is the part's alone, and a module's constant read
    through the module is the number it holds.
- `crow setup`, and a compiled build, fetch the pieces Crow's own
  toolchain lacks. A toolchain crow 0.8 fetched, which an upgrade keeps,
  has no standard library for the browser, so every `crow build --target
  web` had failed and advised rustup, which Crow's toolchain does not
  use. A fetch cut short had left a toolchain without its standard
  library, which every later build took as whole.
- Speed. Every interpolation's lowering shares the program's signatures
  (Myna starts in 55 s, from 134), and a pattern compiles once per
  thread.
- The rest are held by parity programs 470–487 and 490–525, errors j80,
  k36–k37 and k40–k50, and the tests web_target, sine_alone, program_args,
  uncalled_literal_rank and setup.

## v0.8.2 — 2026-11-07

(0.8.1 was tagged and never released: GitHub no longer runs the macOS
image its build asked for, and the release now builds on `macos-15`, for
macOS 14 and later.)

Thirty-one bugs that building Myna (a data workbench written in Crow, at
github.com/agncrow/myna) found, fixed in Crow, each with the test that
reproduces it. Nothing breaks: a program 0.8.0 ran the same way in both
modes runs the same way here.

### Fixed

- Pages and apps. A computed layout width (`width = '`share`%'`) reaches
  the compiled page through the layout engine. A handler's parameter the
  body changes is `mut`. A session's `a.name` reaches a part's state. A
  page's path fact is the part's fact of that name, one rule in the four
  places that had each matched by suffix (`:model_name` had met
  `new_model_name`). An attribute is computed before a child that moves
  what it reads. Void elements have no end tag in both renderers, from
  one list, and the test harness reads them as a browser does.
- Derivations. A derivation over files is computed again after any
  handler, route, test line or the top level writes a file, in both
  modes. A derivation indexed (`names[0]`) in another derivation or a
  handler is typed as its item. The compiled harness reads a derivation
  of big ints, moments or frames.
- Tests. The compiled app a test opens is built from the program's
  declarations alone, as the interpreted one is (its top-level effects
  had run). A dependency's helper handed as a value is not refused in a
  test that only reads. A refusal inside an imported part is placed in
  the part's file at its own line.
- Types and values. A value a guard knows has failed hands back its
  failure, not the function's answer type (`json[p]` had become a
  response). A moment moved by an int read from text builds. An early
  return narrows an int read from text, which stays 64-bit. A standard
  module's local named like a page's fact is the module's own.
- Effects. Only a reader whose answer can fail is stamped: `exists`,
  `args` and `env` with a default had a moment interpreted and none
  compiled (the spec says so now).
- Names. Web's `text` of text beside sys's `text` of bytes is web's where
  web is imported, and the response check reads the same resolver.
  `crow check` knows sys rows as defined names.
- The rest are held by parity programs 458–469, errors k33–k35 and served
  pages 28–33.

## v0.8.0 — 2026-10-30

Agents and the standard library in Crow: the agent loop (`act`), MCP over
HTTP and stdio, skills and subagents are modules written in Crow, and the
compiler holds the language alone (design rule 24). A frame's column holds
vectors, a column is written by the dot, one verb (`query`) runs every
statement, effects have kinds, and any package may use the sys layer and
process memory — Magpie, the storage engine built on them during this
release, is a package of its own repository. Breaking changes first.

### Breaking

- The Rosetta Code run's questions, decided (Vijay, 2026-10-29;
  rosetta/QUESTIONS.md). A function's local named like a name an import
  makes — `e` or `mean` under `use math`, `code` under `use bits` — is
  refused where it is written, as the same name at the top level, a
  parameter and a loop's variable were (errors k30, k31): it had shadowed
  the import silently. A computed whole number past 2^53 in a list written
  down as a vector stops where the list is made, naming `push` (454): it
  had been rounded silently, `[a, 3]` holding 2^60 for `a = 2 ^ 60 + 1`.
  `fmt`'s zero fill goes after a number's sign, `-0042` as printf pads,
  where it had been `00-42` (450). A page's top-level `seed[n]` runs before
  its declarations are set, so the facts' draws are seeded (452). The
  axis form of `concat` takes the axis as a number written down or named
  (`axis = k`): a third piece held in a variable is joined as a piece.
  The standard library's modules rename the 64 locals the first rule now
  refuses in their own tests (`start`, `flushed`, `e`, `head`, …).
- A call of a function that answers nothing, handed a value that can
  fail, answers that failure (spec, Auto-Propagation): dropped by its
  line, a function hands it back and the top level halts, `cannot drop
  an error value`. It had been typed as nothing, so the failure vanished
  in both modes (parity 370).
- `input[]` at the end of standard input is an error value, `.ok` false
  and reason `end of input` (333): it had answered empty text that did
  not fail, the same as an empty line, so a loop reading lines could not
  tell the two apart. Read lines with `line = input[]` / `while line.ok`.
- A variable, a parameter or a loop variable named like one of the
  program's own functions is refused where it is defined (spec, Names
  Are Never Ambiguous): `fn first[scores]` beside `fn scores[x]` had read
  `scores[0]` as the function's call, a silent wrong answer in both
  modes. A record's name read as a value (`p = Point`) is refused with
  the fix (it had been an internal error), and a number written with an
  exponent (`3.301e23`) is refused saying Crow writes none — `3.301 *
  10.0 ^ 23`, or `float['3.301e23']` — where it had been read as a
  second statement.
- One value for several names is refused before the program runs, in
  both modes (spec, Multiple Assignment; Design Note: No Destructuring):
  `a, b = xs` and `c, d = pair[]` had run interpreted and not built
  compiled. The refusal gives the form in the program's names (`r =
  pair[]`, then `c = r[0]`, `d = r[1]`). Values of another count than
  the names are refused too: a value past the names had been dropped,
  and a name past the values left unset.
- A loaded file's empty cell is missing in a column the program's reads
  type: read one at a time it is an error value of reason `missing`,
  `.ok` false, in both modes and for a page's data source too, as the
  spec says. The reads had typed the cells plain, and a missing cell had
  read as `''` or NaN with `.ok` true. A program that decides on one now
  meets the refusal a failed value meets, and a list of such cells used
  as a mask is refused: fill the column first. On the way, a call
  answering a list of values that can fail, given an argument that can
  fail, builds compiled, and an item read from such a list keeps its
  failure.
- A module of the program's takes no standard module's name (spec,
  Importing): `use math` where a `math.co` of the program's lies — or a
  package `math` under `crow_modules/` — names two modules and is
  refused at the import, naming the file and how to rename it. The
  import had reached the standard module silently, and the file's
  functions failed as the program ran. The standard library's own
  sources are not the program's.
- A column is written the way it is read (spec, Frames): `df.name =
  values` writes a column where the frame lies — a new column, or one
  replaced; a scalar repeated down the rows — and `with` is gone from
  the language (an unknown name now). After a dot a column's name reads
  as text does, a backtick inside it an interpolation: `df.lag_`k` = …`
  and `df.`name` = …` write a column by a computed name, and read one
  the same way; a header no dot can write is reached as `df.`'in px'``.
  `frame.new[a = xs, b = ys]` stays, each column such a write. Values of
  another length than the rows stop the program where `with` had
  answered an error value. `crow fix` has no rule: write `x = with[x,
  'n', v]` as `x.n = v`, a chain over `frame.new[]` as the literal, and
  a `with` in expression position as a write on the line before.
- One statement verb (spec, db, Statements): `query` runs every statement
  and answers a frame — the rows a SELECT answers, the rows a RETURNING
  clause reads back, an empty frame for a statement that answers none.
  `exec` is gone: write `query`, and a write that must say what it
  touched reads it back with `RETURNING`; the count of rows affected is
  not answered. Whether a call reads or writes is the statement's to say:
  a literal SELECT, VALUES, SHOW, EXPLAIN, DESCRIBE or PRAGMA asked is a
  read, anything else a write (RETURNING included), and a statement
  built as the program runs is a write — a derivation that hands one is
  refused, the fix being the literal with `?` for its parameters.
  `migrate[conn, dir]` is gone too: migrations are the tool's, `crow db
  apply <dir> <url>`, beside `crow db diff`. The db module is `connect`,
  `query`, `insert`, `transact` and `describe`. On the way: a ClickHouse
  statement that answers no rows had failed through `query` ("the rows
  end early"); it answers an empty frame now.
- Effects have kinds (spec, Effects Have Kinds): each builtin's row says
  what it reaches — `console`, `files`, `files.write`, `network`,
  `db.read`, `db.write`, `mail`, `clock`, `random`, `input`, `process`,
  `exit`, `shell`, `session`, `waits`, `serving` — and every rule about effects
  is stated by kind, once. What changes for a program: a view may reach
  nothing but the console, the clock (one moment per event) and a draw,
  and a derivation only reads (`files`, `network`, `db.read`, `clock`,
  `process`) —
  a view reading a file or querying a table (the book had taught "query
  at render time"; a derivation is where a page reads a table), a
  derivation sending a notice, had passed and were performed at every
  render; a call the context cannot hold is refused in one wording
  whatever the builtin, naming the function it is reached through
  (`mail`'s own wording goes). In a handler, a failed argument stops the
  handler only for an effect held to its commit (`session`, `db.write`,
  `mail`); a read, a request, a query or a command with a failed argument
  answers the failure, as any call does. `exists` is an effect (`files`),
  so a loop over it keeps its order and a derivation may read it; `args`
  and `env` are stamped with their capture moment, as reads of the world
  are. `crow check`'s reach names a file's effects by kind (`db.read`,
  `db.write`, `files.write`, `shell`, `input`, `waits` where it said
  `database`, `files`, `shell`, `process`).
- `chat`'s and `follow`'s `max` option is `tokens` (`chat[m, talk, tokens
  = 200]`): the module's options are its functions' defaults now, and a
  parameter may not be named like a builtin. A conversation's next user
  turn is `asked[talk, text]`, beside `said[talk, reply]` and `told[talk,
  call, text]`; `ask[text]` still begins one. A program that bound `asked`
  as a name of its own under `use llm` is refused, as any clash with an
  import is: rename it.
- A tensor compared with a number is a mask of its shape: a matrix's is
  its rows of bools (`[[1.0, 2.0], [3.0, 4.0]] gt 2.0` is `[[false,
  false], [true, true]]`), as numpy's is. `where` over it keeps the matrix
  (it had answered a vector), `not`, `and` and `or` keep its rows, `sum`
  counts it, and `m[m gt 2.0]` is the matrix's numbers where it is true
  (it had stopped). A tensor whose rank the program does not show,
  compared with a number, is refused, naming it.
- `min` and `max` answer NaN where a NaN is held — of a tensor, along an
  axis, of two numbers — as numpy's do and as `sum` carries one (a NaN had
  been passed over), and of no numbers the program stops (`max of
  nothing: an empty tensor has no largest number`; they had answered
  `-inf` and `inf`).
- `split[s, '']` is the text's characters, with no empty piece at either
  end (`['', 'a', 'b', 'c', '']` is `['a', 'b', 'c']`), and of empty text
  `[]`. A walk that skipped the ends by position (`slice[cs, 1, len[cs] -
  1]`) now drops real characters: walk `split[s, '']` as it is.
- `gamma_dist[α, β, n]`'s β is the rate, the mean α/β — the textbooks',
  R's, Stan's and PyTorch's (α, β) — so `gamma_dist[1.0, λ, n]` is
  `exponential[λ, n]`. It had been the scale, the mean α·β.
- A `later[f]` asked again while `f` is in flight runs `f` once more when
  it ends, from the state as it then stands, however many arrive
  meanwhile; it had been skipped, and a page could keep the earlier run's
  answer where the interpreter, running each inline, showed the latest.

### Added

- Magpie, a storage engine written in Crow — an ordered log kept as a
  directory of files written once, read as the current state, a change
  stream, a search, the nearest vectors, an aggregate and an as-of join,
  with HTTP, Kafka and Redis doors — is a package of its own repository,
  `github.com/agncrow/magpie`, under the Business Source License 1.1,
  with a knowledge graph (`packages/kg`) and a feature store
  (`packages/features`) beside it; its book and the article introducing
  it are at agncrow.github.io/magpie. Built during this release, it
  stands on what the release adds to the sys layer and on `use memory`,
  and needs Crow 0.8.0 or later.
- `stack[frames]` in `use frame` stacks a list of frames in one pass, as
  `stack[tensors]` stacks tensors (two at a time had copied the whole at
  each step).
- `terms[text]` on the sys layer: the words of a text, split as a search
  index and a query split them.
- `concat[a, b, c, …]` joins any number of pieces, as `concat[[a, b,
  c]]` joins a list written down (453); `sort` orders fractions and
  decimals by value (456); math's `sum` of a list of ints is an int with
  every digit, so `sum[xs] % 10` runs (451); and a list of 0s an item of
  which is written a record holds records or none, its 0s none — the
  empty buckets of a hash table (455). Vijay, 2026-10-29.
- `atan2[y, x]` of two numbers is a number, by the tensor's rule (two
  numbers had been refused, where `sin` of one is its number).
- `use memory` (`remember`, `recall`, `revise`, `forget`, `canonical`):
  process memory — a record a program holds for the process under a name,
  shared by its threads, one kind of record per name, the names a tree (a
  name forgotten with every name beneath it), a path's records forgotten
  when `rm` removes the path. `revise` runs a function under the name's
  lock and hands it the record, copying it only where the function's
  answer can fail. Reading is the `held` effect, every other call
  `held.write`; the compiled program holds each record as its own type
  (`crow_runtime::memory`), alike in both modes.
- `wrap[x]` in `use bits`: a whole number's low 64 bits as the int of
  those bits, with a growing form.
- `wrapmul`, `wrapadd` and `wrapsub` in `use bits`: arithmetic wrapped to
  64 bits — a hash's multiply per byte, a linear congruence, a checksum,
  an offset from a base — which ints that grow had no way to say; and
  `float_bytes`/`float_values` on the sys layer, a chunk's floats as their
  bits at once.
- Bytes written in place, on the sys layer (for Magpie's kernels, rewritten in Crow): `bytes[n]` (zero bytes to
  write into), `set[bytes, i, v]`, `push[bytes, v]`, and `concat[a, b]`
  appending where `a` lies — each in place where nothing else holds the
  bytes, in both modes, through the take bridges and the emitter's taken
  path the tensors and texts already use; the lowering's split of a
  self-reading write (`taken_in_place`) applies to any module's in-place
  row now, not the core's alone.
- Numbers in bytes, files by region and columns as their parts, on the
  sys layer (for Magpie's kernels): `pack[n, width,
  little]` and `unpack[bytes, at, width, little, signed]` (an int as its
  1, 2, 4 or 8 bytes and back), `ieee[x, width, little]` and its reader
  `ieee[bytes, at, width, little]`, `digest[bytes, 'crc32']` and `hash[…,
  'crc32']`; `file[path, from, n]` (a region read without the rest),
  `modified[path]`, `flushed[path]` (written through to the disk),
  `link[from, to]` (a name claimed once) and `move[from, to]`; and a
  column as its parts — `cell_kind`, `ints_of`, `floats_of`, `bools_of`,
  `millis_of`, `zones_of`, `vectors_of`, `vector_width`, `text_bytes_of`,
  `text_ends_of`, `present_of`, `missing_in` — and back, `ints_column`,
  `floats_column`, `bools_column`, `moments_column`, `vectors_column`,
  `text_column`, `text_dict_column`, with no value per cell.
- A column of vectors (spec, frame: "A `vector` column"; design
  rule 24's one exception this round, on Vijay's word): a frame's
  column holds vectors of one width — an embedding per row — written
  from a matrix or a list of vectors, read one cell at a time as a
  tensor and whole as its matrix (`tensor[df.e]`), shown as a tensor
  shows, carried through the verbs that need no order (a mask, `select`,
  `head`, `stack`, `join`, `group` with `count`/`first`/`last`, `where`,
  `unique`, `pivot`), refused by the ones that do (`sort`, a `sum` or
  `mean`, `rank`, `fill`, `unpivot`, a text function) in both modes with
  one wording, saved as JSON records or Parquet (a fixed-size list of
  float64) and read back, and refused by CSV. The cell's type is a
  tensor inside the column's, so the compiler gained no type. Magpie
  holds such a column as a float chunk of rows × width and finds the rows
  nearest a query vector. The frame runtime's unit tests, the
  self-check's `colvec` value and a book block hold the column.
- `sys.filesize[path]`: a file's bytes from its metadata.
- MCP over stdio (spec, mcp: The stdio transport): `server[command =
  'npx -y @modelcontextprotocol/server-filesystem /tmp']` names a server
  by the command that runs it, as `shell` takes a command; the process
  starts at the first message, stays while the thread that started it
  lives — one per command on each thread, so a served program's handlers
  never share one — and is started again if it ends; each request is one line on its input with
  the `_meta` every request carries, the response the line carrying the
  request's id, notifications and late answers passed over, a line that
  is no message refused with its words; the server's standard error is
  the program's. `discover`, `catalog`, `tool` and the loop's `servers =
  [s]` are the same calls over either transport. `listen[tools = [f,
  g]]` makes a Crow program such a server over its own standard streams,
  answering as `answer` answers a route — and a legacy client's
  `initialize` is refused naming the revision spoken, on both transports.
- A process the program talks to, in the sys layer (spec, sys):
  `start[command]` runs the command through `sh -c` with its standard
  input and output piped and answers a socket — `send` and `recv` on its
  stream, `leftover` and `unread` for what a read took past a message —
  one process per command on each thread; `close` of its stream ends
  it as the MCP stdio transport says a client ends its server: the input
  closed, its exit waited for, then TERM and KILL to its process group.
  No new handle kind: a process is a socket, as a WebSocket's connection
  is.
- The agent loop, `act` (spec, llm: The loop is the module's):
  `act[m, talk, tools = [f, g]]` runs the model's tools until it answers
  or a limit stops it — each reply's calls answered by the tool of its
  name through `apply`, a name no tool has, an argument of the wrong
  kind and a tool's own failure each told to the model as a failed
  result that says why, so every call is answered; `rounds` (8) and
  `budget` (tokens in all) as the limits, stopping after a reply's calls
  are answered so the conversation stays well-formed. Answers a record:
  `text`, `stop`, `rounds`, `usage`, `talk` and `steps`, a frame with a
  row per model call and tool call. `told[…, failed = true]` tells a
  failure by hand; Anthropic's wire carries it as `is_error`. Written in
  Crow in the module (docs/agents-design.md).
- The loop's gate: `allow = [g, h]` names functions of the call, each
  asked before a tool runs and answering a bool; a call one refuses is
  told to the model as a failed result (`remove is not allowed by the
  program`, `how` `refused` in the steps frame) rather than run, and a
  gate that takes another count of parameters or answers another kind is
  the call's error before any model is asked.
- A subagent is a tool that runs the loop (spec, llm): a function the
  parent model calls, whose body runs `act` with a model and a tool list
  of its own and answers the inner run's text — nothing new in the
  language, verified in both modes against a server that scripts a
  delegating run and against a local model. A run that failed fails the
  tool, so the parent model hears a failed result that says why; the
  parent's steps frame shows the delegation as one tool row whose `ms`
  covers the inner run, and the inner run's steps are the tool's own to
  read.
- The loop's context, skills and servers: `keep = n` cuts the tool
  results of rounds older than the last n to a stub naming their size,
  `compact = n` asks the model for a summary once a reply has read n
  tokens and goes on from the summary alone, `skills = folder` reads a
  folder of skills in the Agent Skills format (agentskills.io: each
  skill's `SKILL.md` frontmatter held to the standard's rules), names
  them in the system prompt and lets the model load one, and the files
  it refers to, through the tools `skill` and `skill_file`; `servers =
  [s]` adds the tools MCP servers offer, called on the server.
- `use mcp` (spec, section 13): the Model Context Protocol, revision
  2026-07-28, over Streamable HTTP — `server[url]` names an endpoint,
  `discover[s]`, `tools[s]` and `tool[s, name, given]` ask it, and
  `answer[req, tools = [f, g]]` in a POST route makes a Crow program a
  server over the functions themselves (`server/discover`, `tools/list`,
  `tools/call`, the errors the protocol names). Written in Crow on
  `request`; tests/mcp.rs drives both directions in both modes.
- An agent with traces, evals and a page, `examples/agent` (the fourth
  reference app; docs/agents-design.md, Traces, evals and a page): a
  support agent over a shop's orders in SQLite — three tools, the refund
  behind the program's gate — every run written to the database as a
  trace (a row per run with its question, model, answer, stop, rounds,
  tokens and milliseconds; a row per step, the loop's own frame handed to
  `insert`) and a page over the traces, the tokens and the latency of
  each run charted; evals as `test` blocks replayed from recorded
  fixtures in both modes — exact checks on the steps frame (the tools
  called in order, the gate's refusal, the stop) and a model-as-judge
  asked for PASS or FAIL — and a page that asks the agent and shows the
  run's steps. Nothing new in the module: the judge is a `chat` with a
  rubric, kept in the example.
- The package lock holds the bytes (spec, Package Manager): `crow.lock`
  records the hash of each dependency as installed beside its commit,
  every command that reads a program refuses a package changed by hand
  under `crow_modules/` until `crow install` restores it, and an install
  refuses a fetch of a locked commit that hashes otherwise. A requirer
  may attest the hash it verified after the version
  (`…@v0.1.2#sha256:…`), in a program's crowfile or a package's, and the
  install holds the bytes to every attestation it meets. Two requirements
  of one package at tags of one major take the higher, saying so, where
  any two sources had been refused; tags of two majors, branches and
  commits that differ still are.

### Changed

- A program builds as fast with a package as with a standard module:
  an imported file's functions that nothing the program reaches names
  are dropped before it is typed, as the standard modules' inliner keeps
  only what a program reaches (a program had lowered every function of
  a package it imported: 424 of Magpie's where its windows reach 239),
  and the checks read a name's rows from the table's index, where
  `check_call` had scanned the table once per call and once more per
  import, and an arity's refusal text twice for every row tried. A
  program over Magpie lowers in 1.6 s; it took 8.5 s, and 1.5 s when
  Magpie was a standard module.
- `sys` and process memory (`use memory`) may be imported by any program
  or package (Vijay, 2026-10-29: keeping them to the standard library is
  a suggestion, not a rule). They are meant for library code — the
  standard library, and a package that needs a kernel's speed, which can
  now live outside the standard library — and a program still serves and
  connects with `serve` and `connect`. They had been refused outside the
  standard library before the program ran; the harnesses' door that let
  the book, the parity corpus and the errors corpus show them is gone
  (`CROW_SYS` stays as the self-check's door to a driver's module, which
  a program reaches through `use db`).
- `later[f]` in a compiled script coalesces where it had skipped: a
  schedule of `f` while `f` runs makes it run once more when it ends, so
  its last run reads every write made before it (spec §15; the sequencer's
  flush). The interpreter runs the work inline, as before.
- `crow fmt` indents at four spaces, the unit every document, the book
  and the standard modules write (it had normalized every file to two),
  and reads levels from the nesting: a line inside a bracket moves with
  its statement, keeping its alignment, and the lines a string written
  across lines runs onto are left as written. One continuation aligned
  at an odd width had multiplied every level of a file
  (`tests/layout/conformance.co` came out four times as deep), and a
  string's lines had been re-indented, changing its text.
- `crow help` lists every command and flag the binary takes, one line
  each, on standard output, held by a test to the flags the binary
  reads; `crow file.co` is documented as the short form of `crow run
  file.co`.
- `crow new --db` declares the program's tables as the db section does:
  `db/schema.co` holds a `setup[conn]` running `CREATE TABLE IF NOT
  EXISTS users (…)`, and `main.co` opens `sqlite://<name>.db` and hands
  it to `schema.setup`; `crow db diff` drafts what a database lacks of
  them. The scaffold lists no migrate job.
- `crow check`'s rules for a view that queries, reads a file or waits
  are gone — a remote query in a view, its `--- crow: remote-render`
  acknowledgment, and blocking rooted at a view — since the compiler
  refuses such a view first; blocking in a handler stays.
- A name beginning with `_` is one `crow check` asks nothing of: `_kept
  = rm[tmp]` keeps a failure it ignores, and the unused-variable advice
  names that form (it had said "use _", which parses nowhere).
- `.coc` bytecode is no longer read (nothing wrote it since `crow
  compile` went): a project's `main.coc` and `crow x.coc` are not Crow
  files.
- A call a view may not make is sent where its kind belongs (spec,
  Effects Have Kinds): a read a derivation may make — a file, the
  network, a database, the process's environment — to a derivation the
  view reads (``read it in a derivation the view reads — `derive x`
  above the view, returning it``), as the book teaches, and a write or
  any other kind to a handler, as before; a call of several kinds goes
  where the one a derivation cannot hold says (`recv`, which waits, is a
  handler's). Every refusal had sent the call to a handler.
- A method call written as another language writes one is taught the
  Crow form there is, never a function Crow lacks (spec, Error
  Messages): `datetime.now()` names `now[]` (it had said `now[datetime,
  …]`), `xs.includes(1)` and its kin name `1 in xs` (it had said
  `includes[xs, …]`), a call through an imported module is that call in
  square brackets, a value's method is the builtin of its name with the
  value first (`upper[s]`), and anything else is told that a call is
  `f[x]`.
- The examples reach `claude-sonnet-5-5` (they had named
  `claude-sonnet-5`): llm's hint, its tests, the spec, the book and the
  design notes.
- The core's names are held, not frozen (spec, Three namespace tiers;
  the book's chapter 8): until 1.0 a core name is added only as a
  breaking change the changelog lists first, since a name it reserves
  may be one a program used, and from 1.0 the core does not grow. The
  spec had said the core never grows while `occurs`, `translate`,
  `decimal`, `fraction`, `halt` and `bucket` joined it this month.
- `packages/models`: `search` answers `Search[best, score, scores]`, the
  best candidate's mean in `score`; the field had been `scorer`, a slip
  of the rename of the function parameter beside it.
- The comparison's ratings follow the measurements of 2026-10-21: Go's
  performance is 9 beside Crow's (comparable on the seven programs),
  Crow's parallelism 8 (data-parallel only: requests and queries never
  overlap) and its data structures 7 (frames, tensors, exact numbers,
  moments).
- The documentation no test reads describes the language as it is
  (2026-10-21): `docs/crow-for-llms.md` (moments as a kind, `in`, ints
  that grow, and the modules a generator reaches for — frames, db, web,
  llm, mcp — every block run), the feature map, the by-example index,
  Appendix B, the comparison (the measurements of 2026-10-21, a section
  on language models), every command and flag in `docs/usage.md` and the
  book's toolchain page, `crow check`'s and the language server's notes,
  the db, frame and math notes, the roadmap's status, and the docs index
  (ten notes it had not listed). In the spec: the error kinds the
  modules answer (`'http'`, `'socket'`, `'auth'`, `'mail'`, `'llm'`,
  `'mcp'`) and what answers `'time'`; a handler's stop by effect kind; a
  dynamic cell read as its use implies; the project layout as the
  toolchain reads it (no folder is discovered but `jobs/`, through the
  crowfile); the note "a moment was a number" marked superseded.
- A parameter read by its fields, and typed by nothing else, is a parsed
  value (spec, Tools are the functions): a function called by name —
  the loop's gate, a tool taking an object, an MCP server's — had been
  refused as "typed by nothing — read it in the body", which its body
  did. A parameter any call types keeps that type; the rule only fills
  the case the compiler refused.
- The book's standard-library pages (`docs/book/src/stdlib/`) are
  generated for every module the manifest lists that has a section of
  its own in the spec, in the manifest's order; a hand-kept list in the
  docs check had lacked a module's page while the book's index linked it.
- The shape of the tensor a builtin answers is declared on its row
  (`table::Shape`, a fixed vocabulary: an argument's own shape, a
  broadcast, a dimension per size, each dimension stated, a reduction, a
  join along an axis, a transpose, rows stacked, a decomposition's
  pieces), read where the call is typed; the compiler's rule by name is
  gone (docs/extending-crow.md, phase 6). What a program sees: the rank
  of every builtin's answer as before, and a list handed where a tensor
  is taken keeps the rank it had as a list. A row that answers a frame
  declares its columns where its kernel fixes them (doc's `chapters`,
  chart's `macd`), and `query`'s row names its provider: what a database
  says a literal statement answers — asked, kept, typed from the
  statement where SQLite does not say, marked where it can hold NULL —
  is crow_db's (`crow_db::describe`), handed the connection's literal
  URL, the statement and the tables the program declares; the form that
  opens a connection says so on its row (`Prop::Connects`). What a
  program sees is as before.
- A handle — a database connection and a transaction's, a socket, a
  stream, a mailer, a response, the server's app, a test's app session —
  is one kind to the language (spec, Type System: Handles), declared
  once beside its module's rows with its name, its word, the type the
  compiled program holds it as and whether a session may hold it; every
  rule about handles (moved not copied, not indexed, not JSON, equal to
  no other, shown as its word, a fact of one the process's) reads the
  one declaration where it had listed the kinds (docs/extending-crow.md,
  phase 5). What a program sees: `type[x]` and the words of a refusal are
  as before.
- A builtin that takes a function declares it on its row, with its
  signature (`any`, `all`, `find`, `later`, `running`, `stream`, `route`,
  `transact`, a chart's `seek`): inference hands the function its
  parameters from the declaration, the kinds check refuses anything else
  in the row's words, the width pass and the classification read the
  same declaration — each had been a list of the builtins' names in the
  compiler (docs/extending-crow.md, phase 4). A list literal of functions
  is a group, held by name: a call through one is a dispatch the compiler
  writes (the members take and answer one kind), and members of several
  signatures are described and called by name alone (spec,
  Specialization). The standard modules describe and call functions
  through sys's `describe[f]` and `apply[f, args]`; llm's tools are
  described in the module (`chat`'s and `follow`'s schemas were the
  compiler's), so a tools list may hold functions of several signatures.
- The compiler holds the language and nothing of any module (design rule
  24; docs/extending-crow.md): what a builtin is — its options and their
  defaults, its effects, its in-place and growing forms, the range of the
  int it answers, the crate feature it needs — is declared on its row, and
  what a module is on its manifest (`modules::MODULES`); the compiler's
  hand-kept lists of names, which had disagreed with each other, are
  gone, and `src/freeze.rs` fails when a compiler file learns a module's
  or a builtin's name. No program behaves differently, except where a
  call's options are refused: the wording comes from the rows now
  (`window[] takes 3 arguments, then n = 0, by = [], span = 0.0, on = ''
  by name`), and `fmt[t, 'HH:mm']` with the style given by position is
  the time style's, where it had been refused. `use web.ui` is a ui
  program to every check, as it was to the lowering.
- `crow test --modules` runs every standard module written in Crow
  against its own test blocks, from the manifest.
- A standard module written in Crow declares its functions by writing
  them (phase 2 of docs/extending-crow.md): a top-level function with no
  leading underscore is what a program calls, typed by its use as any
  function is, its options its defaults — which may now be `[]` or
  `map[]` — and a helper begins with an underscore. The statistics, the
  neural-network formulas, the token functions, a socket's `socket` and
  `close`, the model functions and the protocol's own are such functions
  now; 45 rows of the builtin table are gone with the JSON text the
  values had crossed them as. A misuse inside one is refused
  naming it and the program's line (`in relu: clip[] takes numbers, got
  an int`). The effects (`read`, `write`, `request`, `mail`, the readers,
  a socket's `send` and `recv`), the variadics (`randn`, `normal`,
  `anova`), `msgpack` (a value of any kind, kept as it is) and the
  database drivers keep their rows until their phases.
- The VS Code extension depends on no npm package: it speaks LSP to `crow
  lsp` itself, in one file of plain JavaScript over VS Code's own API, and
  is packaged by Python's standard library. No workflow runs Node.js: the
  release, CI and the book's site use git, rustup, `gh`, Python and curl
  where they used GitHub's JavaScript actions, npm and `vsce`. The
  extension is published to Open VSX with each release; the Marketplace
  takes the release's `.vsix` by its web page.
- `rsi`'s warm-up is the spec's: from the second row, the mean gain and
  loss of the deltas there are until `n` have come, then Wilder's
  smoothing — as it was, now written down and held to a reference.

### Fixed

- A row its children fill exactly fits in the layout engine (`fits`,
  `box`): sized to its children by the row around it, the row subtracted
  their widths and gaps in another order than it had added them, and the
  floats differed in their last bits — `fits` answered false for the
  Magpie book's top bar at 1280 pixels. A row overflows when it is short
  by a hundredth of a pixel or more, and a wrapping row breaks before a
  child only past that.
- A missing cell reads as one placeholder through the sys layer's column
  rows in both modes (0, 0.0, false, empty text, zeros), where the
  interpreter had handed a float back as NaN and the compiled program as
  what was written.
- `rm` of a directory removes it where a writer added a file while it
  was being emptied (a parity program had left its directory behind).
- An int `unpack` reads from 1, 2 or 4 bytes is known to lie within what
  those bytes spell, of either sign (`IntRange::Unpacked`), so arithmetic
  over it stays in 64 bits: it had been any 64-bit int to the width pass,
  and sums over such fields grew.
- `hex` writes its digits from a table, where it had formatted each
  byte.
- A package linked into `crow_modules` names every file it brings by
  the package, however deep its own imports go. A file its main file's
  import imported had been prefixed as the program's own — the package's
  root read where the link points, which says nothing of `crow_modules` —
  so a program's `deep.co` beside the package's was "declared twice",
  the baseline put the package's file in the program, and the package's
  inner files were read as the program's parts.
- A package installed beside a program — its main file and every file
  that imports — is held to its tests where it is made: it is not
  validated alone in each build of the program, and its tests' calls no
  longer type the program's copies of its functions. They had typed a
  copy at every frame its tests made (Magpie's `put_rows`), so the helper
  it hands `revise` had several copies and was refused as a value, and
  checking its files alone had been half the program's build.
- Two names of process memory are taken in name order (Vijay: "made
  public again, two locks would be taken in name order"): inside a
  revision, another name is revised, recalled, remembered or forgotten
  only after its own, and one before it is refused as a revision reaching
  its own name is — a runtime stop, alike in both modes. One thread
  revising 'a' then 'b' inside it, another 'b' then 'a', had hung the
  compiled program for good while the interpreter answered (Rosetta Code,
  Mutex; parity 440). Programs may import `memory` now, so the library's
  own discipline is the language's rule.
- A stop inside a script's `later` work ends the work, says why
  (`runtime error: line …`) and lets the script go on, in both modes, as
  the spec's "a failure stops it" says: the interpreter, running the work
  inline, had ended the program, and the compiled program's thread had
  ended in silence (parity 441).
- A function every return of which is a failure, handed to `revise`,
  answers a failure of the record's kind: compiled, it had answered `()`
  where revise's closure took the record, and the program did not build
  (Rosetta Code, Mutex; parity 442).
- A call is refused where no row of its name takes the arguments that
  are known, each at its place, an argument of no known kind fitting any:
  any unknown argument had spared the whole call, so `frame.window[f,
  'qty', 3, 'sum']` in a function nothing calls reached the lowering,
  which handed the int to the text parameter — "internal error: the
  lowered program disagrees with itself" (errors k16).
- In a part whose own file does not import ui, an element's or a
  control's name is any name, in an app that imports ui: a list named
  `table` or `span` is a list, and a select of a frame is frame's (each
  file's imports are its own). Magpie's lists had been refused as
  elements outside a view in the magpie example app.
- A stop inside a package installed under `crow_modules` names the
  program's line whose call reached it, as a stop inside a standard
  module's function does: it had named a line of the package's file the
  program never wrote (`line 1582` of Magpie's main.co, where the program
  handed `merge` a parsed value on its line 11). A part of the program's
  own names its own line, as before.
- A package installed from a repository comes without its own
  `crow_modules/`, the links its repository keeps to the packages it is
  written over: `crow install` puts those beside it, and copied with it,
  kg's link to magpie had become a second magpie inside kg whose every
  name was "declared twice" beside the magpie installed for it.
- `crow test --served` serves an app with the packages it links: the
  copy each mode serves from had held only the app's files, so an app
  over an installed package exited before serving, "2 mistakes".
- A program's function named as a standard module's inlined functions
  are (`_frame_of`, `_math_mean`: the module's prefix, then a word) is
  the program's own. It had been taken for the module's by its name
  alone and read in the module's scope, where the program's functions
  are not seen: its call of one stopped the interpreter, "does not run
  'total' yet" (parity 439). A function is a module's when the module's
  source declares it.
- A float's bytes are the same on every machine: `sys.float_bytes` and
  `sys.ieee` write a NaN as the one quiet NaN (0x7ff8…, 0x7fc0… at single
  precision), whatever bits the arithmetic left in it. x86's `0.0 / 0.0`
  sets the sign bit where ARM's does not, so a Magpie file holding a NaN
  was other bytes on the Linux runner than on a Mac, and the file
  module's recorded digests failed there (CI's first run of Magpie in
  Crow). The bytes a Mac wrote are unchanged.
- A function `any`, `all` and `find` apply to each item of a list takes
  the items as they are in compiled programs too: given a list holding
  growing ints, its parameter grows, and a list of 64-bit ints or a
  vector handed to it elsewhere is converted. The width pass had passed
  no item's range to the parameter, so a list of growing ints was handed,
  item by item, to a parameter held in 64 bits, and the program did not
  build (parity 438; fuzz seed 1793331019).
- `sys.tokens` reads ASCII text a byte at a time, where Unicode's
  letters and lowercase are ASCII's (the words the same): Magpie's
  scanned search, a quarter of whose time had gone to decoding characters
  and lowercasing words through Unicode's tables, takes 57 ms where it
  took 62 (the Rust kernel's 11).
- A compiled program reads a field of a value that can fail where it
  lies once the line has checked the value, as it reads a record's: the
  record had been copied out whole, its lists and all, at each field read
  (Magpie's scanned search copied every hit at each of its fields).
- A column read by a computed name of a frame that can fail — `g.`c``
  of a function's frame, as a summary's is — propagates the frame's
  unwrap, as a pick does: compiled, the call had read the frame as it
  was held, and the program did not build (parity 381).
- Bytes appended from a range are one copy: the lowering fuses
  `concat[a, slice[b, i, j]]` into `core.__concat_slice`, and the split
  it makes of `a = concat[a, slice[a, i, j]]` — the slice held, then the
  append — into `core.__extend_within` (fuse.rs; both modes, the ends
  and the refusal `slice`'s). Magpie's decompressor had copied each
  literal run and each match into a slice and that slice again: 50 MB
  decompressed in 34 ms, now 17 (the Rust kernel's 9; parity 380). An
  overlapping match — a run — is copied as whole repeats, doubling each
  time, where it had been copied a byte at a time. And `unpack` reads its
  bytes where they lie, where a copy reversed had been an allocation at
  every field a decoder read.
- What writing Rosetta Code's tasks in Crow found (rosetta/; each fix
  with its parity program, 331–357). Maps: an empty map written at an
  int key holds ints as keys, and `keys` of a function's int-keyed map
  is a list of ints (331); a key the width pass cannot bound (`10 ^
  xs[0]`) is no value the map holds, and `values` of a map of growing
  ints is a list of them — the lowered program had disagreed with itself
  (350). A function that can fail and answers nothing ends well on a
  bare `return` or on a last `if`, `while` or `for` (332), and a
  recursive one ending on a call of itself (339). `int[text]` items handed
  to `sort`, `sum` or `max` are numbers (334). `fmt` lays out an int past
  64 bits, a decimal and a fraction with every option (335, 347).
- Whole numbers written down and grown with `push`, or written by
  position, are a list of ints — every digit kept (`fib = [0, 1]` had
  rounded past 2^53 interpreted and overflowed compiled; 336) — and so
  when the pushed value can fail (351): the loop's shape pass had joined
  the failure into a tensor's variable. A list pushed as an item of a list
  of lists keeps its items' ranges (337); a loop over whole numbers
  written down ranges its variable by them, which had been read as any
  64-bit int and overflowed compiled (357); a growing field read through
  a record-or-none link keeps every digit (338); numbers held two ways
  (a literal list beside a list of growing ints) compare by value (342).
- A float written at a nested position of a holder of ints (`g[0][0] =
  2.5`) makes every row a row of floats, rows pushed or collected before
  converted where they meet the grid (352), and so does a float written
  into whole numbers written down at the top level (358); a literal written into a
  list's item, a map's value or a record's field is the list it holds
  (344). A local written into a list by position or into its own
  record's link is copied (343); a record from a call that can fail is
  handed where a link is taken (345); a call through a list of functions
  types its members (346); a function handed a list of vectors and a
  list of lists has a copy for each (341). An item of a list nothing is
  put into, read or written by position, stops at the first position in
  both modes — compiled it had been read as a function (353).
- Names: a variable named `bytes`, `match`, `from` or `print` — words
  another module or another language owns — is the program's (340); a
  record named like a type the compiled program names (`Vec`, `String`,
  `Self`, the runtime's `Crow…`) and a function named like its own
  helpers (`crow_stop`) are renamed out of Rust's way, shown as declared
  (354); a backslash before an interpolation (`'\\`e`'`) is a
  backslash; a view in a program without `use ui` is refused with the
  fix.
- A parallel loop's threads have the program's stack: a recursion
  inside one had aborted the process, 643 calls deep interpreted (355). A
  loop's variable written in its body is the round's own copy — compiled
  it had been bound immutably and not built (356). Indexing a top-level
  list that can fail reads the item where it lies (it had copied the list
  at every read: 300 times slower compiled), and `join` of a statement
  loop's item that is a list builds.
- More of what the Rosetta Code tasks found (parity 359–387). Lists:
  a list given `[]` that meets `join` before the push typing it takes the
  push's kind (359); a map filled by position at the top level and handed
  on is typed by its writes (360); a list literal holds its items in one
  form — numbers held as a tensor beside a list are the list, whole
  numbers beside floats floats (365) — and lists whose items hold numbers
  the other way, at any depth, are converted item by item (382); rows of
  whole numbers written down keep every digit (366, 371), a list of lists
  one of whose lists grew holds growing lists (376), and `concat` of a
  range and growing ints grows both (384). A literal returned beside a
  list of growing ints is that list (377); a function's answer follows
  its body once every item is known (378); a list of rows beside a matrix
  is the matrix, not a tensor of lists (379); one copy of a function
  takes a matrix of ints and one of floats as floats (400); a list pushed
  onto another before its own items are known (383), an item written
  through a record's field (385) and a local a collecting loop yields
  (387) are typed by what is written later; whole numbers a loop gives a
  list of ints are a list of ints from their declaration, read so on a
  line above that assignment too, and a tensor of floats given a list
  stays the tensor (372). Each had been an internal error in both modes
  or a compiled program that did not build.
- Failures: a value that can fail written into a field made plain holds
  the failure (362); written by position inside a function it is handed
  back (363); a loop over a list that can fail walks its items (364);
  `values` of a map that can fail (361); `error[…]` where an item goes —
  in a list literal, pushed — is a failure of an item (401).
- Ints: -2^63 divided by -1, and its `abs`, grow to 2^63 (367);
  arithmetic on an int-keyed map's key grows (368); a width past 64 bits
  handed to `fmt` beside a float stops alike in both modes, where it had
  chosen the growing form for the float (386; `crow check --self`).
- Compiled builds: loops reusing a name Rust reserves (369), a loop over
  moments handing each on (373), records compared where one is lent
  (374). Under `use math as m`, a bare name is the core's (`min`), the
  program's own function or a variable (`sum = [1, 2]`), never math's —
  each had been refused as math's (375).
- Refused before the program runs, with the fix (errors j88–j93): what a
  function answering nothing gives, read by position; an item of a list
  nothing is put into, computed with or read (parity 353 became j91); a
  collecting loop whose last line answers nothing; a record declared
  inside a body; a comparison word Crow does not have (`if k ge 0` is
  told `gte`, where it had been told the block has no body).
- A wrong answer, compiled only: a function answering a list whose items
  can fail (`[turned]` on one path) and returning a plain list on another
  (`split_up[turned]`) had answered an empty list — each item is now the
  success it is (399); the IR's verifier refuses a success handed on
  under another payload, the shape of that slip. Builds that had failed
  compiled: a view's markup returned by a plain function (388), a map of
  failures answered through a failing argument (389), `concat` of a list
  whose items can fail and a plain one (390), a moment a loop borrows
  handed to a function inside an operator (391), a call handed `error[…]`
  directly answers that failure (392), a record of no fields (393).
  Agreeing modes where the lowered program had disagreed with itself: a
  function handed as a value answers what it answers once its callees
  are copied (394), rows of ints written down and grown at the top level
  (395), a whole number written into growing ints by position (397), a
  map of text written a value that can fail by key — decided where it is
  written, as a list's item is (398), maps of ints and of floats handed
  to one function (402). An int and a growing int are one kind: `answer =
  0` then `answer = m + 1` of a growing `m` had been refused, "from int
  to int" (396). A body may end on `halt[…]`, which no path goes on past
  (403; the row's new `Prop::Ends`, beside `exit`'s).
- Refused before the program runs (errors j94–j97): a top-level variable
  read before the line that gives it its first value; two calls handing
  a function taking a function two functions of two answers (spec,
  Specialization); a collecting loop whose last line is a `for` or
  `while` statement, which is no value (the interpreter had collected the
  inner loop's last value, the compiled program nothing); a parameter
  returned beside a return of another kind, named at the returns — the
  parameter had taken the function's other answer as its type, and the
  refusal had landed in another function.
- Builds that had failed compiled, now agreeing (parity 404–414): a
  function of the program's named like a form of a module it does not
  import (`connect`, `fits`, `box`) is the program's — its calls had been
  checked against the form (404); a top-level variable's one assignment is
  judged against nothing an earlier round guessed (405); a tree's links
  pushed onto a stack of records (406); a map of maps written two levels
  down (407); whole numbers written down joined by `concat` with a list
  of growing ints keep every digit (408); a record-or-none field that can
  also hold a failure (409); a list or a map a loop borrows, compared
  (410); a local handed back before the line that types its items (411);
  a function value handed a value that can fail takes its payload (412);
  a function a record's field holds, called through it (413); a call
  through a member of a list of functions handed in answers the members'
  kind (414); a list of plain items given a literal whose items can fail
  holds the good ones and refuses a failed one at the assignment, where
  the reassignment had been refused as a change of kind (415); a list
  holding an int past 64 bits handed where numbers are taken is its
  numbers interpreted too, that int its nearest float (416); a call in a
  `while` condition is handed what the loop's body grows — the width
  pass had read it with the variable's range from before the loop, and
  `while not check[big]` stopped at the first round past 2^63 (417); a
  stop in a `while` condition names the `while` line in every round,
  where the interpreter had named the body's last line after the first
  (418). A decimal of 65,535 places or more shows, where Rust's
  formatter had stopped the program, and the lines `log` wrote before a
  stop inside its own formatting are no longer lost on a pipe. A
  fraction or a decimal of 0, 1 or -1 raised to any int is exact, as an
  int is — past 32 bits it had stopped as a number no memory holds, and
  past 64 the exponent had been refused naming no `^` (419).
- Three copies that made a loop quadratic, found writing a
  lambda-calculus machine (Rosetta Code, Universal lambda machine): a
  `return m` inside a loop's body moves `m`, since nothing reads it after
  (compiled, a record returned from inside a `while` had been copied at
  every call: 41.8 s, now 0.25); `x = f[x, n]` whose call can fail hands
  `x` to the call as `x = f[x]` does (a list grown by such calls had been
  copied at each: 40,000 calls 5.2 s, now 0.03 interpreted); and a vector
  held in a record's field or a list's item grows where it lies, as a
  list there does (`b.xs = push[b.xs, i]`: 200,000 pushes 4.9 s, now
  0.04 interpreted), so a matrix written through a field is written
  where it lies too. A gather by an index tensor and a matrix's row read
  the numbers they name where they lie: each had copied its whole source
  (1,000 gathers of 3 numbers from 4,000,000 took 2.3 s, now 0.001), and
  a walk of a matrix's rows had copied the matrix once per row (Rosetta
  Code, Facial detection in a photo). A parallel collecting loop works
  its first item where it stands and hands the rest to the cores only
  where their time is worth the pool's round trip (`cores::worth_sharing`,
  both modes): a loop over ten flags called 20,000 times had waited on
  the pool at every call, 1 to 4 s interpreted where the loop in order
  took 0.02 (Rosetta Code, Average loop length); a loop of heavy items
  still runs on every core. A `return` inside a `for` hands
  back what the loop walks beside its item as it did (420), and a loop
  walks what its body assigns anew as the loop began, where the compiled
  program had not built (421). A parsed JSON whole number past a signed
  64-bit int, within 2^64, is an int with every digit — `type` had said
  float and `int[…]` answered the float's digits (422). A window's sum,
  minimum and maximum over a column of ints are computed on the ints,
  every digit, where they had gone through floats (423). A moment's text
  outside the years 0 to 9999 is ISO 8601's expanded year — its sign and
  four digits or more, `-0005-06-01`, `+10000-01-01`, as `fmt`'s date
  style writes it — and reads back as the moment: the sign had counted
  among four digits and read back a day off, and a year past 9999 had not
  read back (424). A function answering a record on one path and `0` on
  another answers a record or none, as the spec says, where it had been
  refused as two kinds (425). A list of numbers met in arithmetic with a
  number is a vector of one axis, so a loop walks it and an index reads
  it, where its rank had been unknown and both were refused (426). A
  variable or a parameter named like web's or the test harness's forms
  (`stream`, `box`) is indexed, where its index had been read as the form
  (428).
  `eigen` answers two vectors, as its row now declares: the imaginary
  parts had been declared a matrix, and a read of one stopped (427). A
  list of no rows handed where a matrix is taken is a matrix of none, of
  the row shape the program's type states, where it had been a vector of
  no numbers whose rows the reader refused (429). A function handed as a
  value where a list of ints is answered answers that list, where a later
  round had reformed it to its body's vector and `concat` met the vector
  (430). A parsed value set into a map that holds nothing yet is held as
  it is, where a row of sys's — which no program imports — had made it an
  int (431). A function called with a list of ints and with a list of
  records is two copies, where one copy's list of records or none had
  taken the ints unconverted (432). A function taking a function, handed
  one answering a truth that can fail and, at another call, one answering
  a plain truth, holds the parameter both fill, where the plain one had
  made it its own and the program did not build compiled (433). A
  function held in a record's field is typed by the calls made through
  the field — there, through a local read from it, or where it is handed
  to a function taking one — where it had been refused as a function
  nothing calls (437); so are functions put in a list one at a time, by
  the calls through its items (436). A record made in a function of the
  answers of two calls of one function at two kinds holds each copy's
  answer, where the first round's answer, read with the kind the later
  call gave, had stayed in the field and the program was refused (435).
  Arithmetic on what a function handed a record and an int answers names
  it a record or none, with the way out, where it had named the record
  alone (k32); and a parsed value pushed onto a variable's list whose
  items nothing said yet, read as a number, says so where it holds text,
  and how to keep parsed values (457).
- Refused before the program runs (errors j98–k15, k30–k32): a field the record
  does not declare, written; a name declared twice (functions, records);
  a function value compared (`eq` had compared by name interpreted and
  by address compiled); a function named `contains` or `has`, which no
  call could reach; a predicate whose answer can fail handed to `all`,
  `any` or `find` (a failure had counted as not passing, silently); a
  member of a list of functions handed where another call hands a
  function by name; a program's own call of sys's `describe` or `apply`
  (the interpreter had stopped, "does not run 'describe' yet", and the
  compiled program did not build); a loop over an item of a list never
  given one (no rounds interpreted, no build compiled). A fault inside a
  string's interpolation is placed at the string's line (k07): it had
  been shown on line 1. A list a builtin takes no row of is named by its
  items' kind (k09): `sort` of fractions had said `got a list`. A value
  missing at an interpolation's end says the interpolation's end, not the
  file's (k10), and a call that answers nothing is named so in a
  refusal, where it had been `void` (k11); `concat` of a list of rows and
  a matrix names the matrix and says how to join one (k12); a function
  taking a function called with lists of two record kinds names the two
  kinds, where both had read "a list of records" (k13), and one called
  with a list of ints and a list of records is refused so too, where it
  had been an internal error (k14). A record's field given two kinds by a
  function's two copies is refused once, naming both — a list's items said
  as they would be alone, `a list of lists of fractions that can fail` —
  where its joined type had grown a level each round of inference, 79
  deep in the next message (k15).
- An item of a list that is itself an item, `cells[k][i]`, is read
  through the inner item where it lies: compiled, the inner list was
  copied whole for each read, and Magpie's summary copied a group's
  every cell once per row and column (19 s where the kernel took 2 ms;
  0.11 s now). A value a guard made known good, lent to a function that
  only reads it, is lent where it lies rather than copied (a file's
  reader, with its whole footer, had been copied at every call reading
  it).
- `bitand`, `bitor` and `bitxor` of 64-bit patterns stay in 64 bits: the
  width pass had read a side of [-2^63, 2^63 - 1] as 65 bits, so a hash
  over 64-bit patterns (Magpie's bloom filter: FNV and murmur over every
  cell a merge writes) ran on growing ints — a merge of 100,000 vectors
  2,157 → 531 ms.
- A growing int handed on through a form that calls a function with
  its own arguments (`revise[name, default, f, k]`) takes the
  function's parameter as a call's argument does: it had been narrowed
  to 64 bits as the form's own, so the revision stopped interpreted and
  did not build compiled (parity 349). A statement's parameters of two
  kinds (`['k`i`', i]`) beside a connection that can fail are bound item
  by item where the call binds its arguments in order: bound whole, as
  one Rust vector of text and an int, they did not build (parity 348).
  And a function copied per signature, handed a list of its other
  copy's answers, takes the list's items once a later call says them:
  the copy made while the list was a list of nothing known had kept it
  so, and indexed it as text compiled (parity 330).
- A function handed to a builtin that calls it with the call's own
  arguments — `revise[name, default, f, x]` calls `f[held, x]`,
  `later[f, a]` calls `f[a]` — is lowered at the version those arguments
  reach, as a direct call is: inference had made a version per
  signature and the lowering then refused the function as a value of
  several kinds, so a page calling magpie's `batch` with two frames
  typed apart did not start in either mode (parity 329,
  examples/magpie).
- A row chosen by name for a value of no known kind is text's, as the
  compiled program holds such a value: `len[p]` of an item of a list a
  record holds that nothing ever fills (magpie's pending parts, in a
  program that only follows a log) had printed a list's length of a
  text, and `follow` and `metrics` did not build compiled (parity 327).
  And `crow check --self` writes the directory a case ran in as `<run>`:
  each configuration runs in its own, and an absolute path
  (`canonical['self_data.csv']`) had made the five runs disagree.
- `remember` and `recall` take a record and nothing else: any other
  value had passed the kinds check and reached the verifier as an
  internal error (errors j85). And an answer of no value handed on as an
  argument — an early round's answer of a function whose first return is
  an error, narrowed by its guard — is noted as a value not known yet,
  as a call's own place is: `merge` of a parsed value had made a copy of
  magpie's `place` whose bytes were no value, and was an internal error
  (parity 328). The stop it makes now names the use without a line
  inside the module (`handed to starts`): the line had been none of the
  program's.
- A local a function returns, its kind not known yet, takes no answer of
  no value an early round of inference had for the function (its first
  return an error): joined, magpie's `_fixed` had written no value back
  to its parameter, and a program calling `backup` alone was an internal
  error. And a function value a standard module's function hands on is
  not refused for parameters nothing types where the program does not
  call that function: only the program's call could type them (parity
  326).
- A parameter is a variable of its function: one the body assigns a
  float (`x = x + 0.5`), or a list of ints the body gives floats, holds
  the wider kind and every call converts what it hands; one reassigned
  another kind (`t = t + 1` of a parsed value) is refused as a local is;
  and a function's answer is its body's, not a guess an earlier round
  made before its callee's copies existed — where the kinds differ, not
  where one answer only adds a failure, which a function value handed on
  keeps (parity 325). Each had been an internal error, the lowered
  program disagreeing with itself (parity 324, errors j84).
- A number handed to a parameter its body reads as text is refused as a
  direct call is, however the number got there: walked out of a list,
  the first rounds had handed the parameter nothing known, the body's
  guess of text had stood against the call's number, and the lowered
  program disagreed with itself (errors j83).
- A parameter every reachable call hands an item of a list of nothing —
  a function handed `[]` walking it into another — is text, as the
  compiled program holds such an item: `'/.pending' in p` of one had
  compiled as a list's `contains`, a field given one had been moved out
  of a lent record, a value of no known kind handed on had not been
  copied, and an effect whose row the item left unchosen had taken a
  growing int unconverted (parity 323).
- A list whose items no type says, read where every row of the name
  takes a list of one kind — a local given `[]`, a record's field given
  `[]` where the record was made, read by `stack` as frames or `join` as
  text — is a list of that kind; compiled, it had been a list of text and
  the program did not build (parity 322). A name whose rows take lists of
  several kinds (`sort`) types nothing by it, except where the row takes a
  tensor, whose numbers a list of nothing always was. Turned over with `not`, such a list is read as a
  mask, so deciding on it is refused in both modes, where `!` of a list of
  text had not built (errors j82).
- A column a function walks with `for` and reads again after is borrowed
  by the walk: compiled, the loop had moved the column and the read after
  did not build (parity 321).
- `json[…]` of a list of frames answers an array of each frame's records,
  in both modes: compiled it had not built, interpreted the route had
  stopped (served 25).
- A local nothing wrote a kind into, handed back where the function's
  other return answers a map of records, holds what the function
  answers: declared a map of text compiled, the program had not built
  (parity 319).
- A plain value written beside values that can fail — `m['b'] = 5` after
  `m['a'] = int[t]`, `set[m, 'c', 6]`, `xs[0] = 7` in a list of such
  values — is a success the place goes on holding, in both modes: the
  interpreter had refused the map ("this map holds done values"), `set`
  had been refused as "an int beside an int", and compiled the value had
  been printed bare; an int past 64 bits beside an int is one kind to a
  map in the interpreter, and a record's field written into a map from a
  loop's borrowed record is copied out of it (parity 318).
- `map[]` is a map of nothing, of the type it is held as: the width pass
  had converted an empty map into one of plain growing ints where the
  map held values that can fail (E0308, parity 317), and the conversion
  of an empty map to growing ints names the kind it reads (E0282,
  parity 316).
- `keys` of a map no key has been written into yet is a list of items
  not known yet: read as text, the guess had become the kind a list
  filled from them held, and the int keys `set` wrote later were refused
  against it (parity 315).
- A part's function names a column by its own loop's variable
  (`df.`k``) whatever the entry names its variables: the entry's `k` had
  the part's renamed apart and the name inside the backticks left as
  the entry's, refused as a module variable (parity 314).
- A function given its second signature only after an earlier round of
  copies is copied too: the rounds had stopped once no function's types
  moved, leaving it uncopied and each call of it answering nothing known,
  so the compiled program read a field of a value that can fail and did
  not build (parity 312; magpie's `group_bytes`, called by the manifest's
  writer and by `file_of`).
- A function compiled code calls is compiled even where it is handed only
  the items of an empty list (`notes[[], []]` walking its lists into
  `note`): the call had been printed and the function left out, so the
  program did not build; a parameter of no known kind is held as text, as
  the empty list's items are (parity 313).
- `select` of a frame in a `use ui` program is frame's, compiled as it is
  lowered: the emitter had printed the dropdown for any `select` of two
  arguments, and inside a standard module's function a `select[whole,
  names]` is never the control (examples/magpie did not build compiled).
- A computed column name inside a function reads the function's own
  variable (`df.`k`` in a loop over `k`): the scoping pass had left the
  name inside the backticks as the program's (parity 311).
- A failure pushed into a list whose items are not known yet is decided
  where the function is lowered: the verifier had found a value that can
  fail in a list of plain values in a function nothing called (parity
  308).
- A standard module's local named like one of its exports is the
  function's own: the inliner had renamed it to the export across the
  whole module (parity 309).
- A literal of items whose kinds are not known yet is typed when they
  are: it had been typed a list in the early rounds and a tensor in the
  last, and disagreed with itself (parity 310).
- A column made from its parts (`ints_column`, `floats_column`, …) keeps
  its kind, and an empty frame's column read by name is an empty column
  of its kind in the interpreter as compiled: both had been read as text.
- A generated program's lockfile follows the runtime's pins: a program
  built where the runtime's `Cargo.lock` had moved resolved its
  dependencies afresh, and an Arrow response differed between the modes
  (served 21).
- A list held in a list, under a map's key or in a record's field grows
  where it lies: `xs[i] = push[xs[i], v]`, `m[k] = push[m[k], v]` and
  `r.items = push[r.items, v]` take the value out, push onto it and put
  it back, in both modes, where reading it had copied the list at every
  push (200,000 pushes under eight keys: 650 ms compiled and 14 s
  interpreted, 5 ms and 72 ms now; the postings builder of magpie.file
  had run 100× the kernel's time — parity 306).
- A record's field given `[]` where the record is made takes the kind of
  what is written into it (`b.items = push[b.items, i]`), and a map of
  maps nothing has written into yet is declared one: both had run
  interpreted and not built compiled (parity 307).
- A function taking a column is copied once per kind of cell: an int
  column and a float column handed to one function had shared a copy
  typed by the first, and the second call disagreed with itself
  (parity 305).
- A list of numbers compared with one number is a mask in both modes'
  types (`3 gte ys`), so a condition of it is refused as a tensor's is:
  it had run interpreted and not built compiled.
- `bytes[n]` of a count the machine cannot hold is refused, where it had
  aborted the interpreter; a shift by a count past 100 bits no longer
  stops the width pass (both found by `crow check --self`).
- A function's branches bind their own locals whatever the program
  names its variables: with `x` at the top level, a function's `x = 1`
  in one branch and `x = 'a'` in the other had been refused ("cannot
  reassign 'x' from int to str — variable type cannot change"), since
  the scoping pass kept the function's `x` as the program's; a ui
  program's functions still write its facts (parity 304, found by
  magpie.file's `plain` beside the encoder's).
- A nested literal of numbers holding an int past 2^53 is refused as the
  rule says (a matrix holds its numbers as floats; a list of ints is built
  with push[…]), in both modes: the row with the big int had been typed a
  list of ints by the flat rule and the other rows tensors, and the
  verifier found "a list of List(Int) holds an item of type Tensor" (errors
  j81).
- A test block reading a top-level value the declarations leave out — a
  value a call made — is refused at the lowering, saying what a test sees
  and to make the value inside the test; the interpreter had stopped as
  the test ran on a bare "undefined variable" (checker::left_out_of,
  carried on the type context).
- An option given by position and by name in one row no longer refuses
  the call where another row of the name takes it: `ieee[bytes, at, width
  = 4]` is the reader's row, whose second position is `at`, where the
  writer's second is `width`; the conflict is the refusal only where no
  row takes the call.
- The width pass bounds a right shift by its least shift: `shift[v, -16]`
  of a 32-bit int is 16 bits, not 32, so a hash's multiply of it stays in
  64 bits (it had gone to the growing form, and a codec written in Crow
  ran its hash on big ints).
- A record's bytes field read into a variable is copied out of the
  record, as a text field is: it had been moved, and a record read again
  after did not build (E0382).
- A module row taking a list whole (`float_bytes[xs, …]`) clones the
  variable where it is read again and moves it at its last read, as a core
  row's call does: the module row's arguments had been printed without the
  owned-kind rule, and the compiled program did not build (E0382);
  `args_by_kind` is the one rule both paths read.
- A bytes parameter a function only reads is lent (`&Bytes`, read where
  the caller holds it), as a list's, a map's or a text's is: it had been
  passed by value, so a hash of four bytes called once per byte of a 50 MB
  input cloned the input at every call.
- A row of any module that takes its collection whole is written where it
  lies, in both modes: `Row::takes_in_place` is the one rule the lowering's
  split, the walker, the prepared form and the emitter read (each had asked
  for a core row with an owned first kind), and the emitter asks the taken
  path for a module row's call as for a core row's — sys's bytes rows had
  copied the buffer at every write, and a codec written in Crow was
  quadratic.
- A refusal inside a standard module's helper two exports share is
  blamed on the export whose call made the refused copy, at that
  call's line (errors j80): `lookup`, valid, had answered for a list
  handed to `latest`'s `upto`, since the helper's copy was lowered
  before its caller's body and the first export reaching the helper was
  named. The parity harness fails a program refused in both modes that
  printed nothing (a refusal is an errors case; a program that stops as
  it runs is parity as before): parity 233 had passed for weeks refused
  (`abs[j.n]` of a parsed value; `abs[int[j.n]]` now). The freeze ratchet
  holds each compiler file to the set of name-shaped literals it held at
  the bless (`tests/freeze/names.txt`), not a count, and records the
  literals that are no name, so a module may later export a word the
  emitter already held (`get`): the count had made magpie's `get` and
  `asof` cost their names. A loaded cell handed to a builtin that takes
  numbers one at a time and a tensor whole (`max`) is a number: the
  tensor row types a cell only where no row of the name takes a scalar
  (the market package had lost its cells' kind). A package of one file
  is `main.co`, which `use kg` resolves to from inside the package and
  from a program that depends on it (kg, features). `latest[dir, columns
  = […]]` reads the log's keys and `_pos` beside the columns asked and
  answers with them: a list lacking them had stopped the fold (`sort:
  column '_pos' not found`).
- The left side of an operator runs before the right side's own
  statements: `put[d, f] eq 1 and latest[d].id eq ['a', 'b']` had read
  the log before the put — the read of a value that can fail is hoisted
  ahead of the statement, and the put had stayed in the expression —
  wherever both sides are computed (a mask's `and`, a comparison,
  arithmetic; `and`/`or` of two truths had already waited). A left side
  that acts is bound first; a quiet one (a name, a literal, a field) is
  not (parity 302). And a column compared with a list, a column or a
  tensor is one truth, as the runtime answers it, not a mask — typed as
  a mask, such an `and` had joined item by item and the compiled program
  had not built (`no method iter for bool`); a column compared with one
  value is a mask as before.
- Inside a standard module written in Crow, a helper's call of a row is
  held to the row's kinds as the program's own calls are: the check had
  read the program's imports, where the module's own imports answer, so
  a list the program handed as `prior`'s position reached `batch_asof`
  through the helper `_asof` — a stop interpreted, no build compiled —
  while a program's own helper chain was refused. The refusal inside a
  helper, which no program calls, names the module function the program
  called whose body reaches it, at the program's line (`in prior:
  batch_asof[] takes … an int, got … a list of ints`); the exported
  functions no longer need to say a parameter's kind in their own bodies
  for the helper's sake (`prior`'s `pack[upto, 8]` is gone).
- A value whose making was refused — an undefined function's answer
  handed to a function copied per signature, typed as the copy a call
  with nothing known reaches — is not judged at a write into it either:
  `v = relu[nosuch[…]]` beside a `relu` of a matrix, then `v[2] = 4.2`,
  had been refused twice, the second time as a matrix write (the
  mistakes fuzzer's seed 1793066246). One mistake, one message.
- `crow check --self` runs every package's test file in a directory of
  its own, as it runs a module's, the run holding a link to the
  repository's `packages` for the references the tests read: kg's four
  runs at once in the repository's root had removed each other's logs.
- Five shapes over a log's open frames that one mode had accepted and
  the other refused (parity 297, found by the magpie's benchmark): a frame
  literal built from an open frame's cells — `frame.new[last =
  [rows.close[i]]]` — builds compiled (the runtime's `Cells` takes a
  list of parsed values: whole numbers as ints, numbers as floats,
  bools, texts, a null a missing cell); a mask conjunction over a frame
  that can fail (`ds[ds.day eq day and ds.status eq 'ready']` of a
  `latest`) is joined truth by truth where the emitter had printed `&`
  of two lists; `sum[where[mask, column, 0.0]]` over a column that can
  fail converts the marked column for math's sum (the verifier had
  refused the call); a helper handed a frame begun as `frame.new[]` and
  filled in a branch is one copy with the open frame's (a frame of no
  known columns is no signature of its own, and the recorded frames are
  joined); and a fallible local assigned in a branch under its own
  guard (`if hit.ok` then `out = hit`) copies its payload out where the
  local is read again (compiled, the frame had been moved: E0382).
- The interpreter compares a column of one kind with a value in one
  loop — numbers, moments or text — where it had asked `holds` of each
  cell: a day's 871,527 timestamps against an instant 12 → 7 ms. A
  column is still read into its cells first (6 ns a row); a column
  value kind in the interpreter is the fix behind this one.
- Ending a process `start` began signals its own group and nothing else
  on Linux: the group had been written `kill -TERM -<pid>`, which
  procps's `kill` (4.0.4, Ubuntu's) reads as a signal to every process
  the user may signal when the pid begins with 1 — on CI it ended the
  unit tests' step and a coverage runner, where macOS's `kill` had read
  it right. The group is named after `--`, and a pid of 0 or 1 is
  signalled not at all.
- A line that holds only a comment opens and closes no block, whatever
  its indentation, as a blank line does (spec, Blocks), in a file and in
  the console. A trailing comment continued aligned under itself had
  been refused ("this line is indented, but the line above it opens no
  block"), a comment at the margin inside a block had ended the block,
  and one before a chain's first `then` step left the step indented
  under nothing.
- A string written across lines counts its lines: a stop, an error's
  trace and a refusal after one had named a line short by every line
  break the string held, in both modes (`line 4` for line 6). A refusal
  on the line such a string closes on is placed and underlined there, in
  the terminal and the editor.
- A crowfile holding `cpu` or `gpu`, keys the spec documents, stopped
  every command ("'cpu' is a core builtin — pick another name for this
  variable"): the crowfile's names are keys, not a program's variables.
  A key another key reads is no longer read back as `done`. Both modes
  take both counts, for the entry and for a job (a compiled run had
  taken `cpu` alone), `crow build --ir` and `--rs` print the entry with
  them, and `crow run -i <job>` runs the job interpreted (it had read
  the job's name as a file's).
- In the console and a notebook, a function one cell defines is the next
  cell's to call (an internal error: "calls 'double', which the program
  does not define"), and a cell that defines a function again runs its
  new body.
- `crow new`: `--db` wrote a `table users` block that does not parse and
  listed a `jobs/migrate.co` it never wrote; `--ml`'s job called `train`
  bare, which is undefined. Every file a flavour scaffolds runs now,
  held by a test of each flavour.
- `crow fix --hazard`'s constraint migration is written as the next
  numbered file and applied as `crow db apply` applies it, recorded in
  `_crow_migrations` (the next `crow db apply` had run it again: "index
  … already exists"). With `--db migrations://dir` it goes in that
  directory ("unknown database URL scheme"). The check prints the exact
  command, the `--db` it was handed included, and the exact file name.
  No message names `crow migrate`.
- `crow check` reported a control whose handler only runs `CREATE TABLE`
  (a setup button, as the book writes one) as a dead control: a database
  write is something a control does. Its reach named a writing query
  `__query_write`; it names it `query`. A failed example truth was
  reported "(at n = 0)", naming an input it never read (the book's
  chapter 9 `fee`): a failure names the inputs only where its line reads
  one.
- A program's own `db/schema.co` is imported by its dot path, `use
  db.schema`, as `views/home.co` is: every `use db.…` had been refused
  as a driver's own module (a driver's, `db.postgres`, still is).
- A second derivative is refused before the program runs, as the spec
  says (Automatic Differentiation): `fn df[x]` answering `grad[f][x]`,
  then `grad[df][2.0]`, had answered 0 in both modes — the inner
  gradient ran on the dual numbers' values alone — where the second
  derivative of x³ at 2 is 12, and `grad[grad[f]]` had stopped as it
  ran, interpreted, and not built compiled. `grad` inside a function
  `grad` differentiates, or inside one it reaches, is refused at its
  line (`grad: df calls grad, and a function grad differentiates
  cannot`), and `grad` handed a gradient where it is written; a function
  that computes a derivative and is differentiated by nothing runs as
  before.
- A gradient held in a variable takes what a call takes: `dloss =
  grad[loss]`, then `dloss[w, xs]` with `xs` read by `load`, had been
  refused on its only assignment ("cannot reassign 'dloss'"), where
  `grad[loss][w, xs]` written inline ran. A gradient applied to a value
  that failed answers that failure, the leftmost, in both modes (the
  interpreter had handed it in, and the compiled call had stopped or
  answered it by whether the failure was the first argument), and a
  function value applied twice to a local that can fail builds compiled.
- `y = 1.0`, then `y = log[3]`, was an internal error ("the lowered
  program disagrees with itself"). The answer of a call that answers
  nothing — a builtin whose row declares no answer (`log`, `sleep`,
  `exit`, `seed` …), or a function of the program's whose every return
  hands on nothing — given to a variable, a field, an item or names
  assigned together is refused where it is written, in both modes:
  `log[] answers nothing, which 'y' cannot hold — call it on a line of
  its own`. A new variable given one had held `done`, and a record's
  field had changed kind.
- A line that drops an index by a mask (`df[df.age gt 50]` alone) is
  refused naming the form the program wrote — `` `f[mask]` answers a
  frame, and this line drops it — keep it: df = df[…] `` — where it had
  named the hidden `__pick_frame[]`; `crow fix` and the language server
  apply the keep.
- A call through a standard module of a name it does not have (`use
  math`, then `math.double[5]`) is refused before the program runs, the
  nearest of its names offered where one is a slip away (`math has no
  'meen' — did you mean 'mean'?`): `math`, a name its own import makes
  so that its constants read, had let any `math.f[…]` by, typed as
  nothing known, to stop as the program ran, interpreted, and not build
  compiled.
- A column the program writes on a loaded frame (`df.when = …`) is the
  program's from then on: what it reads of it afterwards asks nothing of
  the file. A column of moments written and compared had stopped the
  load ("the frame has no column 'when'").
- A statement handed a parameter that failed answers the failure, as any
  call does: the interpreter had stopped (`cannot bind done as SQL
  param`), inside `transact` too, where the compiled program answered
  it. A list parameter holding an item that failed builds compiled. In a
  handler a read answers the failure and a write stops the handler, in
  both modes; a read had stopped it in both.
- `insert` answers the database's refusal (rows that break a constraint,
  a column the table lacks) as an error value of kind `'db'`, in both
  modes: the compiled program had unwrapped it and panicked, and the
  interpreter had stopped.
- `describe[conn, sql]` answers what the compiler reads: a computed
  column typed from the statement, a column that can hold NULL marked
  `?` on SQLite and Postgres, `IN ?` described as a list of one. It had
  answered the database's word alone.
- `crow test --docs` reads a call of a name only where `name[` begins a
  name: the coverage check could have counted a builtin as called inside
  a longer name, and the standard library's pages had linked `area[…]`
  to the `a * b` row and `greet[…]` to the moment's `t` rows.
- The task board's committed baseline is the app as it is (`query` where
  it had `exec`, reach by effect kind): it had been accepted before both
  changed, and no suite diffs it.
- The book's site is built again (`docs/book/site.co`): its page view
  read a file for the mark's version and the harness's sample chapter
  was read inside a view, which a view may not do since effects have
  kinds — CI's test job and the Pages workflow had failed at that step
  on every push since 2026-10-20, so the live book stayed at
  2026-10-18's. The version is worked out once and handed to the view,
  the sample's chapter is written in the program, and the gate's list
  in `CLAUDE.md` runs the step as CI does.
- The book's contents list the `chart` and `sys` reference pages: the
  site writes the pages its contents list, and the standard library's
  index had linked two it never wrote.
- Examples that did not run: `examples/dashboard.co` queried inside its
  view, refused since effects have kinds (it reads through a derivation,
  as the book's last chapter does); `examples/multifile` named its own
  module `math`, which `use math` never reaches (it is `arith`, and a
  function is handed `pi` as a parameter, which it does not see
  otherwise); and the parallelism examples described statements run in
  waves and a loop that logs running at once — they show a loop whose
  body only computes, timed at one thread and at eight. Five of the
  book's error blocks were refused for an indented comment rather than
  the mistake they show; each is refused for its own now.
- The interpreter had run two to four times slower since the compiler's
  freeze began (n-body 2.0 s to 8.0 s, k-nucleotide and reverse
  complement twice their time; the compiled program untouched): the
  questions it asks of a builtin's name after every call — whether the
  answer is stamped, whether a list grows in place, whether a rehearsal
  records the call — had become scans of the whole table by name when the
  hand-kept lists became the table's. The table is indexed by name, built
  once, a row's stamp is read by its place in the table, and a rehearsal
  is asked about first; n-body is back to 2.2 s. A test holds the index to
  the scan's answers and to being far faster than one.
- A parameter reassigned in its body from a value that can fail (`words
  = maybe[1]`) keeps the kind its calls hand it: the body had typed an
  untyped parameter as a value that can fail before any call typed it,
  and a call's plain argument — a function's answer, a local, a value
  that can fail — was then handed bare to a `Result` parameter; the
  interpreter ran it and the compiled program did not build (E0308),
  while a literal argument, which types the parameter first, built. The
  type had depended on the order inference met the body and the call.
  `act[…, system = prompt[]]` is such a call: the loop's `system` is
  reassigned from the skills' prompt (parity 278; found building
  examples/agent).
- A part's function is named as the program wrote it wherever `describe`
  names it — the name a model is told, calls back and the steps frame
  records, and the name a refusal uses: it had been the part-qualified
  internal name (`agent_support_order_status`) when an entry imported the
  part and the written name when the part was the entry, so a trace and a
  recorded fixture differed by which file was run (tests/described.rs).
- `crow check`'s snapshot store keeps an answer holding a line break: it
  had written the answer whole, one line per answer, and read it back as
  its first line, so a function answering several lines was reported
  changed by every check after the first. A backslash, a line break and a
  carriage return are escaped on the line now; a stored answer holding a
  backslash is rewritten in that form at the next check, and reads the
  same.
- A program's function in a group handed to a standard module's function
  (`tools = [weather]` to `act`) was never noted as called where the
  module applied it by name, since a program's functions are invisible
  inside a module: the function stayed untyped and the compiled program
  called one it did not hold ("cannot find function `weather`"). The
  note records the signature itself now, and the dispatch's call of such
  a function is lowered as the program's call it is, where the interpreter
  had met a by-name call of a function it does not run (parity 274,
  tests/llm_server.rs).
- A program's own top-level value named with a standard module's prefix
  (`mcp_s = server[…]` under `use mcp`) was printed as a Rust constant,
  by the rule that hoists a user module's values, and the compiled program
  did not build: a standard module hoists no value, so its prefix names
  none now.
- A function copied per signature was scanned without entering its own
  scope: its first assignment to a name was not a local of its own, and
  inside a standard module's copy the program's top-level names were
  visible. The copy of llm's `act` made for a second tool list read the
  program's `one` — the record the first call answered — as the loop's
  local `one`, and refused the module's own push in both modes (parity
  275). A copy's scan enters the function's scope as the function's own
  does.
- `find['a', 'b']` under `use sys` had reached the layer's `find` of
  bytes (the one resolver read the core's runtime rows alone, and the
  core's `find` is a form), and the lowered program disagreed with
  itself: a core form that declares its kinds comes before a module's
  row, as a core row does.
- A derivation indexed (`trades[trades.qty gte min_qty]`, a mask over a
  derived frame) read as a call of the derivation, "'trades' expects 0
  arguments, got 1": a derivation is read like a fact and indexed like
  one. And a call written with its module was read for its effects by
  its bare name, so `ui.input[…]`, the element, counted as the core's
  `input`, which waits on the reader: the module's own row says.
- A function called from a copy of its caller, with an argument whose
  kind settles only once another copy answers (`inner[may[m, false]]`
  inside a function called with text and with a parsed value), was never
  copied for that kind, and the compiled program did not build; a loop's
  variable whose item kind was not yet known kept a binding of the same
  name from outside the loop; a standard module's local named like a
  page's fact made the module's function a handler; a value that can
  fail, converted where a function's parameter takes another form and
  lent to it, was handed by value, so the compiled program did not
  build; and a loop's item from a frame's column whose cells can be
  missing was typed as nothing known by the width pass (the rule for a
  loop's item knew no column), so a function writing the item into text
  did not build compiled, where the interpreter stopped on the missing
  cell (parity 268). Each fixed.
- Three misuses the lowering had let through to a backend that could not
  build them are refused before the program runs, in both modes, each
  naming what it found: a list whose items no type says compared with
  text (two kinds are not compared; bytes compare with bytes alone), a
  function returning two kinds (`return 'a'` beside `return x` of an int:
  `returns an int where the function answers text — a function answers
  one kind`, where it had been an internal error), and a field read of a
  value that has none or that a tensor or a moment lacks (`text has no
  field 'provider'`, `numbers has no field 'id' — its fields are shape,
  dtype, device`; a map's field is its key, read as the program runs).
  And a parameter handed `[]` that the body reads where a builtin takes
  numbers is a list of numbers (`mse[[], m]` stops as the row had: `pred
  and target must be one length`), where the compiled program had held
  the list as text and not built. Found by crow check --self once the
  modules' rows were gone.

## v0.7.0 — 2026-10-18

Crow held to itself: `crow check --self` runs about 100,000 cases from the
compiler's own tables in five configurations, each answer held to the
spec's, and what it found is fixed. Breaking changes first.

### Breaking

- A value that can fail, dropped by its line — `write[path, text]`,
  `query[conn, sql]` or `rm[path]` on a line of its own — is decided on as
  a branch on it is: a function hands the failure to its caller, a
  handler stops, the top level halts with `cannot drop an error value —
  <reason>`. Its failure had gone by unseen in both modes. Assign the
  value to keep a failure on purpose (`kept = rm[tmp]`). To find the lines
  a program has, `CROW_DROP_AUDIT=1 crow build --ir file.co` lists them.
- `slice` counts a negative position from the end, as an index does:
  `slice[xs, 0, -1]` is all but the last (it was empty: a negative end had
  been taken as 0), `slice[xs, -2, len[xs]]` the last two.
- `f.kind` (or `.ok`, `.reason`, `.trace`) of a frame that holds a column
  of that name is refused, naming `rename[f, 'kind', 'another']`: the dot
  is the frame's status, never the column, and it had read the status
  where the column was meant.
- `describe[conn, sql]` answers a frame of `name` and `type`; its `kind`
  column had been unreachable as `d.kind`.
- `m[i] = x` on a matrix is refused (one position of a matrix is its row):
  it had written the flat number `i` while `m[i]` read the row. A number
  of a matrix is written `m[i][j] = x`, a row `m[i] = row`.
- `filter` is removed: a mask picks a frame's rows as it picks a list's
  items, `f[f.age gt 30]` (`filter[a, b]` is `a[b]`). A mask that compares
  the frame's own columns is still computed in one pass. A frame's index
  takes a mask alone: `f[0]` and `f['name']` stay refused.
- `pad`, `append`, `date`, `elapsed`, `today` and `nodes` are unknown
  names like any other: the messages that named their replacements are
  gone, and a program may give the names to functions of its own.
- `-x ^ 2` is `-(x ^ 2)`: the power binds before the sign (`-3 ^ 2` is
  -9; it had been 9).
- A matrix's items are its rows: `slice`, `reverse` and `pop` of a matrix
  take rows (they had counted its numbers), and `sort`, `x in m` and
  `join` of a matrix are refused.
- A route's handler answers a response, and a function answers on every
  path: a handler that answers none is refused in a program that serves
  (compiled it had been an empty 200), and a function that can end
  without its value is refused at the line (it had answered `done`
  interpreted and not built compiled).
- A response's body is text and its status HTTP's: `text`, `html`,
  `redirect` and `respond` of another kind are refused (compiled they had
  not built), and `respond`'s status is 100 to 999 — refused where it is
  written outside, a stop where it is computed (it had answered 599
  interpreted and 200 compiled).
- `later[f, a, b]` in a page's handler is refused: a page's `later[f]`
  runs `f` on the page's state, which keeps what `f` needs (compiled, the
  arguments had been dropped and the page had not built). A script's or a
  server's `later[f, a, b]` is as it was.
- A select bound to a fact takes only a value it offers (a radio's and a
  tab's too): a forged event's value is refused, unless a free input binds
  the same fact.
- Refused where they are written, in both modes (one had stopped
  interpreted and not built compiled, or answered differently): a write
  into text, a frame, a column or a parsed value; a mask as a write's
  position; an item, a map's value or a record's field of another kind; a
  function value nothing types, wherever it is handed; a function that
  takes a function called at two kinds; a field asked of a list that can
  fail (`csv[…].b`), as one of a list is; `encode` of bytes (it had
  answered null); handles compared; `tensor / tensor`.
- A trailing window over times that go back stops, saying where (it had
  summed rows by no reading of "trailing"); `onehot`'s classes are 1 or
  more; `moment[seconds]` past 100,000,000 days of 1970 stops (it had
  clamped to the year 292278994).

### Added

- A matrix's row is written in place, `m[i] = [7.0, 8.0]`, as a list of
  numbers or a tensor of the row's own length; a part of a tensor of more
  axes the same way (`c[i] = matrix`). A value of another shape is refused
  before the program runs, or stops where its shape shows only as it runs.
  It had been refused, the matrix built anew.
- A frame's column of bools is the mask it makes where a mask is taken:
  `f[f.active]`, `where[f.active, a, b]`, `names[f.active]`, and negated
  or joined, `not f.active`, `f.active and f.age gt 30` (negated it had
  been one bool, and joined it had not built compiled).
- A frame's column is picked by a mask, `f.name[f.age gt 30]`: a column of
  the same kind with its missing cells kept, as `f[mask].name` reads it.
- A list of lists of numbers is a matrix where a tensor is taken:
  `tensor[rows]` and `stack[rows]` (both had stopped interpreted and not
  built compiled).
- `crow upgrade` replaces the binary the install line put in
  `~/.crow/bin` with the latest release, held to its published hash as
  the install line holds it; `--version X` installs that release (a
  downgrade too), and `--check` says whether a newer one is out. A crow
  installed another way — a checkout's build, `install.sh --dev` or
  `--source` — is left as it is, and the command says how it upgrades.
- `crow check --self` holds Crow to itself, mechanically: about 100,000
  cases written from the compiler's own tables — every builtin with the
  kinds it takes and their edges (one parameter at a time and two at
  once), every collection at every kind of index, every operator over
  every pair of operands, the shapes and the paths a value takes — and
  families for served routes, views drawn as pages, pages driven by their
  events, files, random draws, gradients, the GPU, the standard library's
  own layer, both database drivers and a WebSocket server, a mail server
  and a language model of the check's own, with the standard modules' and
  the packages' own tests. Each runs in five configurations that must
  agree (interpreted, walked, unfused, unmoved, compiled), and each answer
  is held to the spec's by a reference written in Python
  (tests/self/reference.py: libm, numpy, scipy, pyarrow, hashlib, hmac,
  re, Python's HTML parser). Any finding fails the gate, and the lists of
  builtins no case calls, no reference answers and forms no case reaches
  only shrink (docs/crow-check.md).
- `json` of a parsed value in a program that serves answers it as it is:
  `json[json[req.body]]` echoes a body.
- A view called outside views answers its markup, in both modes: logged,
  held in a variable, measured.
- A tool only handed to a model is typed by what its body reads: a
  parameter handed to `upper` is text, and its schema says so (only a
  call had typed one).

### Changed

- A call evaluates every argument, left to right, before the leftmost
  failure is its value, in both modes (the compiled program had skipped
  the arguments after a failed one).
- A tensor divided by a number divides each number (it had multiplied by
  the reciprocal and rounded twice: `[3.0] / 2.5` was 1.2000000000000002).
- The runtime bundle carries only what macOS arm64 and Linux x86_64
  build: every other vendored package (Windows', WebAssembly's and a few
  more) is a stub of its manifest, which cargo still reads, and the
  download goes from 84 MB to 43 MB.
- Arrow and Parquet are at 60, which reads Parquet's metadata without the
  Thrift crate.

### Fixed

- The Linux binary needed the system's OpenSSL 3 (`libssl.so.3`), which
  a slim container or an older distribution lacks: the live pages' HTTP
  client uses rustls now, as the rest of Crow does, and CI and the release
  check that the binary needs only the system's own libraries.
- A recursive function that adds its own answers into a local and returns
  it (a backtracking search's count) is held in 64 bits compiled; it had
  been a growing int, every addition paying for it.
- A function called with arguments of different types is checked at each
  signature it is compiled for: `set[cols, …]` where one call hands a list
  had run interpreted only to stop and not built compiled; it is refused
  before either mode runs.
- `stack` of a list of lists whose numbers can fail is refused in words;
  it had reached the compiler's own check as an internal error.
- `max`, `min` or `sum` of a tensor that can fail is a number that can
  fail; it had been typed as nothing known, and the compiled program did
  not build (found by the fuzzer).
- `m[i][j] = x` writes a matrix's number where it lies, in both modes; the
  interpreter had stopped on the chained index and the compiled program
  had not built. A matrix held in a record's field, a list's item or a
  map's value is written the same way (`g.cells[i][j] = x`), where both
  modes had failed too.
- `xs[mask]` of a list read from a value that can fail (a file's text
  split into lines) builds compiled; it had run interpreted only.
- `crow stop` stops a program the interpreter serves (`crow run -i`) and
  `crow dev` with what it serves; it had said nothing was running. A
  process a stale pidfile names is signalled only when it runs in the
  project's directory.
- The console runs a paste of several lines as one cell (it had waited
  behind its continuation prompt), reads a `view`, `test` or `derive`
  block whole and an `else` with its `if`, and tells a program that
  serves pages to run from its file.
- Dependencies with security advisories updated: rustls and its
  certificate checker, rand, and (through Parquet) Thrift; OpenSSL is gone.
- `follow` and `next` lost a piece of a model's reply whenever one of its
  events straddled two reads of the connection, and `recv` of a socket
  lost a message when a wait ended inside it: what a reader held is put
  back before it reads more.
- With the GPU on (`gpu[]`), a view of a tensor placed there — a
  transpose, a slice — is its own numbers: it had been read, multiplied
  and taken `exp` of as the storage under it (`transpose[m]` was `m`,
  `slice[v, -2, 3]` the first two). A number taken from or divided by a
  tensor there is one operation in both modes (they had shown different
  digits, and `sigmoid` and `softmax` with them), and a small number
  reaches the device as itself (`t * 1e-12` had multiplied by 0).
- A name two imported modules give, called with a kind neither module's
  row takes — `load` of a tensor under `use frame, math` — is refused as
  one module's call is; it had stopped interpreted and not built compiled.
- `grad` of a function through `floor`, `ceil`, `round` or `abs` runs in
  both modes (the interpreter had not run the whole number's form on a
  dual number, and the compiled program had not built).
- `factorial` and `gamma` of a whole number are exact (`factorial[3]` had
  been 6.000000000000007).
- A compiled page draws a child of any kind — a tensor, a map, a record, a
  moment, a parsed value, a frame, a column — as the text `log` writes for
  it (it had not built); the interpreter takes as attributes only the map
  written first in an element (it had taken every map child so), draws a
  missing cell as missing (it had drawn 0), and both escape a quote alike;
  `class = ''` writes no class in both.
- A record fact's field written in a handler is stored (interpreted it
  had stopped, compiled it had changed nothing the page saw).
- `stream[feed, 2 ^ 100]` and `later[f, 2 ^ 70]` hand the whole number on
  (they had stopped at 64 bits); `msgpack` of a decimal builds; `json` of a
  map with int keys answers (it had been a 500 interpreted); a tensor
  holding 2^63 is encoded as 2^63.
- `linspace` ends at its end; `norm` of nothing is 0 (it had been -0);
  `conv` of nothing stops with its reason (it had overflowed); `floor`,
  `ceil` and `round` of an int past 64 bits is itself; `push` or `set` of
  one onto 64-bit ints holds it; a wait past what a clock holds is none
  (it had panicked).
- Programs that had not built compiled now do: an int literal past 64
  bits, `.^` with a number on its left, a list or a map of ints written a
  float, a write into a map with int keys, a response logged, a tensor
  beside a failed number, `describe` inside a function, and a function
  handed the answer of another called at two kinds.
- One mistake is one message: a function value nothing types, and a rank
  the unknown value reached, are no longer said beside the misspelling
  that caused them.

## v0.6.1 — 2026-10-14

### Added

- The mark: the `(o.o)` every command prints, as `assets/crow.svg`, on
  the README, the book's pages (favicon, touch icon and top bar, their
  addresses versioned by the mark's own bytes) and the editor extension.
- The editor extension is published with each release: to Open VSX
  (Cursor, VSCodium, Gitpod) now, and to the Visual Studio Marketplace by
  trusted publishing once the Marketplace accepts it; the release page
  keeps the `.vsix` for VS Code meanwhile. Its version is Crow's.

### Fixed

- The book site made its directory before writing a page, so a fresh
  checkout published every chapter; the Pages site had answered 404 for
  all but the front page and the specification.

## v0.6.0 — 2026-10-13

The first release of the alpha: the one-line install, and everything
since v0.5.0 (2026-09-06).

### Breaking

- `contains[xs, x]` and `has[m, k]` are written `x in xs`; `gather[…]`
  is `concat[…]`; `pad` and `append` are gone.
- One moment kind: `now`, `moment`, `fields` and `fmt[style = …]` replace
  `calendar`, `parse_time`, `datetime`, `tz` and `time[]`.
- `then` chains are written as lines.
- `nodes[n]` is retired: `crow launch n` starts the processes and
  `env['CROW_RANK']` names each.
- Map literals are `map[k = v]`; a map holds one kind of value; a map's
  keys have a kind (text or int).

### Added

- One line installs Crow: a prebuilt binary for macOS arm64 and Linux
  x86_64 from the release, verified; the interpreter, the tests and the
  servers need nothing else. `crow setup` (or the first `crow build`)
  fetches the pinned Rust toolchain and the runtime into `~/.crow`; with
  no compiler present, `crow run` says so and interprets.
- `use llm`: a language model as a connection (`reach`, `ask`, `chat`,
  `follow`, `embed`), tools as functions, over Anthropic's and the
  OpenAI-compatible wire formats.
- Request fixtures: `crow check --record-fixtures` keeps what a request
  answered, `crow test --fixtures` replays it in both modes with no server
  and no model.
- The HTTP client, the readers, S3, mail, WebSockets, `math.stats` and
  the ClickHouse and Postgres drivers written in Crow on the `sys` layer.
- Ints that grow past 64 bits, decimals and fractions; `use bits`.
- Packages held to a reference: `symbolic` (PySR), `models/boost`
  (scikit-learn), `graph` (networkx), `optimize` (scipy), `retrieval`
  (scikit-learn, rank_bm25), `gpt` (nanoGPT), `vectors` (faiss); the frame
  verbs held to pandas.
- The `rag` reference app; the error-message overhaul and `crow fix`; the
  rehearsal, the app baseline and the scenarios in `crow check`; routes
  reading the app's derivations.

### Performance

- Compiled programs at Rust's speed on the benchmarks game set; the
  interpreter on an instruction form with typed registers (fannkuch from
  77 s to 1.3 s); frames faster than before by 2 to 10 times and ahead of
  polars on load, sort, join and unique; TechEmpower plaintext at Rust's
  speed.

## v0.5.0 — 2026-09-06

The version the alpha starts from.
