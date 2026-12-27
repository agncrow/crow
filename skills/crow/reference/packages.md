# Projects and packages

## A project

A folder with a `crowfile` is a project. `crow new myapp` makes one (`--web`,
`--ml` and `--db` add a page, a job, a table), and nothing is rearranged as it
grows:

```
myapp/
  crowfile        name, entry, deps, jobs
  main.co         the program crow run starts
  AGENTS.md       notes for coding agents: add what is particular to the project
  lib/part.co     your own files: use lib.part, then part.half[3]
  views/home.co   a page: use views.home, then page['/', home.render]
  jobs/train.co   a job the crowfile names: crow run train
  crow.lock       what crow install took: commit it
  crow_modules/   the packages themselves: never edit, never commit
```

A crowfile is Crow, and only assigns:

```
name = 'myapp'
deps = map[stats = 'github.com/agncrow/pie/packages/stats@v0.1.0', shared = './libs/shared']
jobs = map[train = 'jobs/train.co']
```

A package is a git repository, or a folder in one, at a tag. There is no
registry to search. Add it to `deps`, run `crow install`, import it by its key,
and call it by that name: `use stats`, then `stats.median[xs]`. A package's
names never come in bare. `crow install --update stats` moves one to what its
version names now.

Before you call a package, read what is installed rather than what you
remember: `crow_modules/<name>/README.md` or `REFERENCE.md` lists its
functions, and `example.co` shows them at work.

## The packages from Crow's makers

The programs below ran against the versions named here. They are not part of
Crow, so its own tests don't hold them; a later version's `REFERENCE.md` wins
over this page.

### Raven: language models, tools and agents

`github.com/agncrow/raven/packages/<name>@v0.2.0`, with `llm`, `mcp`, `flow`,
`journal`, `context`, `routing`, `actions` and `evals`.

```crow,ignore
use llm

--- the current weather in a city
fn weather[city]                          --- a tool: the comment above it tells the model what it does
    return 'sunny in `upper[city]`'       --- reading city as text makes its schema say text

fn only_lisbon[call]                      --- a gate: the call in, whether it may run out
    return str[call.args.city] eq 'Lisbon'

m = llm.reach['anthropic://claude-sonnet-5-5']       --- the key comes from ANTHROPIC_API_KEY
r = llm.chat[m, llm.ask['Capital of Mongolia?'], system = 'One word.', tokens = 50]
if not r.ok
    halt[r.reason]
log[r.text]

done = llm.act[m, llm.ask['Is it warm in Lisbon?'], tools = [weather], allow = [only_lisbon], rounds = 8]
log[done.text, done.stop]                 --- done.steps is a frame of every call made
```

A model costs money at every call: tests don't call one. Test the tools and the
gates as the plain functions they are. A model on this machine
(`openai://localhost:11434/llama3.2`) is a stand-in for trying the loop.

`mcp` serves a program's functions as tools to any client, and calls another
server's:

```crow,ignore
use web, mcp

--- the current weather in a city
fn weather[city]
    return 'sunny in `upper[city]`'

fn served[req]
    return mcp.answer[req, tools = [weather]]

route['/mcp', 'POST', served]
serve[8000]
```

### Magpie: a log kept as files

`github.com/agncrow/magpie/packages/magpie@v0.1.4`. Append batches of rows and
read the newest version of each key, the rows since a position, or a search.
Its licence is the Business Source License, free for development and tests:
read `LICENSE` before it goes into a product.

```crow,ignore
use magpie, frame

put = magpie.batch['orders', frame.new[id = [1, 2], qty = [10, 20]], by = ['id']]
if not put.ok
    halt[put.reason]
put = magpie.batch['orders', frame.new[id = [2], qty = [25]], by = ['id']]
now_held = magpie.latest['orders']
log[now_held.id, now_held.qty]            --- [1, 2] [10, 25]
```

### Pie: statistics and learning

`github.com/agncrow/pie/packages/<name>@v0.1.0`: `stats`, `models` (regression,
trees, clustering and the like), `nn` (networks), `optimize`, `symbolic`,
`graph`, `retrieval`, `vectors`, `gpt` and `bert`. Core `math` holds only
tensors, sums, `grad` and linear algebra, so a median comes from here.

```crow,ignore
use stats, models.regression

marks = [52.0, 61.0, 68.0, 79.0]
log[stats.median[marks]]                  --- 64.5
line = regression.fit[[[1.0], [2.0], [3.0], [4.0]], marks]
log[regression.predict[line, [[5.0]]]]    --- a number for each row
```

### Lory: drawing in the browser

For a page that draws itself: charts that move, maps, 3D, games. It has no
version yet, so clone `github.com/agncrow/lory` beside the project, write
`deps = map[lory = '../lory/packages/lory']`, run `crow install`, and build with
`crow build --target web main.co`. An ordinary page of forms, tables and charts
needs none of it: `crow guide pages`.

## Writing a package

A folder with a `crowfile` that names it, a `main.co` whose functions are what
others call, and an `example.co` that shows them and prints the same in both
modes. A name that begins with an underscore stays the package's own. Never
name a file after the package or after a standard module.
`crow test --packages` in a repository with a `packages/` folder runs every
package's tests and its example both ways.
