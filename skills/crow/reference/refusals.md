# Refusals, and what to write instead

A refusal reads `file:line:column: what is wrong — what to write`, with the
line and a mark under the place. It comes before anything runs, and is the
same interpreted and compiled. A message that begins `runtime error:` or
`error:` came from the running program instead.

How to work through them:

- Mend the first one first. Later ones are often its echo.
- `crow fix file.co` makes the changes a message spells out. What it leaves
  needs a decision of yours.
- The names in a message are the program's own. If one says `in f: …`, the
  place is inside `f`, though a call elsewhere may have decided the kind.
- `crow build --types file.co` prints the kind worked out for every variable,
  parameter and answer. Look there when a message names a kind you did not
  expect.
- A message that says *a bug in Crow* is one. Make the program smaller and
  report it; don't work around it in silence.

Each refusal below is checked against the compiler, message and all.

## Names

### A function reads a top-level variable

```crow,error
rate = 0.2

fn tax[price]
    return price * rate

log[tax[50.0]]
```

```text
block.co:4:20: in tax: 'rate' is a module variable, which a function does not see — pass it as a parameter, or wire the function as a handler
```

Hand it in, with a default where one value is usual:

```crow
fn tax[price, rate = 0.2]
    return price * rate

log[tax[50.0]]
```

```text
10
```

### A name is a builtin's, or an import's

```crow,error
fn spread[values]
    return values[0] - values[1]

log[spread[[5, 3]]]
```

```text
block.co:1:11: 'values' is a core builtin — pick another name for this parameter
```

```crow,error
use math

sum = 0
```

```text
block.co:3:1: 'sum' is provided by math (imported on line 1) — rename the variable, or import qualified: use math as m
```

Pick another name (`nums`, `total`), or keep the module's names behind a
prefix:

```crow
use math as m

sum = m.sum[[1.0, 2.0]]
log[sum]
```

```text
3
```

### A module that only another file imports

Every file has a `use` line for what it calls itself.

```crow,error
log[floor[2.5], sin[0.0]]
```

```text
block.co:1:17: sin[] is math's: add `use math`
```

## Kinds

Crow works out one kind for every name before the program runs. Most refusals
of this family say that two uses disagree.

### A list, or a map, of two kinds

```crow,error
row = ['AAPL', 100]
```

```text
block.co:1:1: a list holds one kind: this one has text and a number — a record (struct) holds fields of several kinds
```

Fields of different kinds are a record:

```crow
struct Order [sym, qty]

row = Order['AAPL', 100]
log['`row.qty` of `row.sym`']
```

```text
100 of AAPL
```

### Text where a number is meant

Text from a file, a form, the command line or the environment stays text until
you convert it, and the conversion can fail.

```crow,error
port = env['PORT', '3000']
log[port + 1]
```

```text
block.co:2:10: cannot use '+' with strings — interpolate to combine ('`a` `b`'), or collect parts and join[parts, sep] to build
```

```crow
port = int[env['PORT', '3000']]
if not port.ok
    halt['PORT is no number: `port.reason`']
log[port + 1]
```

### A condition that is not a bool

```crow,error
orders = 3
if orders
    log['some']
```

```text
block.co:2:4: 'orders' is an int, and a condition is true or false — compare it: x gt 0, len[xs] gt 0, s ne ''
```

```crow
orders = 3
if orders gt 0
    log['some']
```

```text
some
```

### `and` or `or` between things that are not truths

There is no `value or fallback`. Ask, then choose.

```crow,error
name = ''
shown = name or 'nobody'
```

```text
block.co:2:1: `or` joins truths — two bools, or two masks item by item — and this side is text: compare it first (x gt 0, x ne '')
```

```crow
name = ''
shown = name
if name eq ''
    shown = 'nobody'
log[shown]
```

```text
nobody
```

### Rows of different lengths

A nested list of numbers is a matrix. Build a list of lists with `push`.

```crow,error
steps = [[1, 2], [3]]
```

```text
block.co:1:1: all inner arrays must be the same length: a nested literal of numbers is a matrix — a list of lists of other lengths is built with push[…]
```

```crow
steps = push[[], [1, 2]]
steps = push[steps, [3]]
log[len[steps], len[steps[1]]]
```

### A parameter whose kind nothing says

A function that is only handed over by name, never called, must read its
parameter as something: `n * 2` reads a number, `upper[s]` text.

```crow,error
fn handled[f]
    return 1

fn echo[x]
    return x

log[handled[echo]]
```

```text
block.co:7:1: `echo` is handed as a value, and nothing types its parameters — apply it in the function it is handed to, or call it directly once
```

## Answers

### An answer that is dropped

```crow,error
xs = [1, 2]
push[xs, 3]
```

```text
block.co:2:1: push[] answers numbers, and this line drops it — keep it: xs = push[xs, …]
```

```crow
xs = [1, 2]
xs = push[xs, 3]
log[xs]
```

```text
[1, 2, 3]
```

### A function that answers on one path only

```crow,error
fn size[n]
    if n gt 100
        return 'big'

log[size[5]]
```

```text
block.co:2:5: size[] returns text, and its body can end here without returning one: end it with the value it answers then — a function answers on every path or on none
```

```crow
fn size[n]
    if n gt 100
        return 'big'
    return 'small'

log[size[5]]
```

```text
small
```

### An answer kept from a call that answers nothing

```crow,error
fn greet[name]
    log['hello `name`']

said = greet['ada']
log[said]
```

```text
block.co:4:8: greet[] answers nothing, which 'said' cannot hold — call it on a line of its own
```

Call it on a line of its own, or have it return the text and log that.

### A collecting loop that ends in an assignment

A plain `for` runs in order and may change a variable; one that is assigned
collects the value on its last line:

```crow
total = 0
for x in [1, 2, 3]
    total = total + x
doubled = for x in [1, 2, 3]
    x * 2
log[total, doubled]
```

```text
6 [2, 4, 6]
```

## Failures

### Asking a parameter whether it failed

```crow,error
fn describe_file[body]
    if not body.ok
        return 'no file'
    return '`len[body]` characters'

log[describe_file[read['no_such.txt']]]
```

```text
block.co:2:12: 'body' is a parameter, and a parameter never holds a failure — a call handed one is that failure, and the body never runs — so `body.ok` is always true: check the value where the caller makes it
```

A call handed a failure answers that failure without running. Ask before the
call:

```crow
fn length_told[body]
    return '`len[body]` characters'

body = read['no_such.txt']
if body.ok
    log[length_told[body]]
else
    log['no file']
```

```text
no file
```

### Stops that only the running program can meet

These lines compile, and stop the program when they meet the case. Ask first.

| The line | It stops where | Ask first |
|---|---|---|
| `ages['bob']` | the map lacks the key | `if 'bob' in ages` |
| `xs[5]` | the list is shorter | `if len[xs] gt 5` |
| `if n gt 3` | `n` is a failure | `if n.ok` |
| `write[path, body]` on its own line | the write failed | `saved = write[path, body]`, then `saved.ok` |
| `int[data.qty]` read as a number | the JSON lacks the part, or it is no number | `qty = int[data.qty]`, then `qty.ok` |
| `f.qty[i] + 1` | the cell is missing | `f = fill[f, 'qty', 0]` |

## Frames

### Rows picked with a number or a name

```crow,error
use frame

f = frame.new[sym = ['A', 'B'], qty = [10, 20]]
log[f['sym']]
```

```text
block.co:4:1: a frame is indexed by a mask, which picks its rows (f[f.age gt 30]): read a column as `f.name`, its cell as `f.name[i]`, and columns with select[f, ['name']]
```

```crow
use frame

f = frame.new[sym = ['A', 'B'], qty = [10, 20]]
log[f.sym[0], f[f.qty gt 10].sym, len[select[f, ['sym']]]]
```

```text
A ['B'] 2
```

### Two columns multiplied

`*` between columns is matrix multiplication; item by item is `.*`.

```crow,error
use frame

f = frame.new[qty = [10, 20], px = [1.5, 2.0]]
f.cost = f.qty * f.px
```

```text
block.co:4:1: `*` between tensors is matrix multiplication over their last two axes and needs tensors of two axes or more, got shapes [?] and [?] (use .* for an element-wise product)
```

```crow
use frame

f = frame.new[qty = [10, 20], px = [1.5, 2.0]]
f.cost = f.qty .* f.px
log[f.cost]
```

```text
[15, 40]
```

## Pages

### A view that does something

A view only shows what the page holds, and runs whenever the page needs it.
Reading a file or a database belongs in a `derive`, writing in a handler.

```crow,error
use web, ui

view notes[]
    return p[read['notes.txt']]

page['/', notes]
serve[3000]
```

```text
block.co:4:14: read[] reads a file — a view shows the page's state and does nothing else, since it runs whenever the page needs it (it may write to the console, and read the clock): read it in a derivation the view reads — `derive x` above the view, returning it
```

```crow,norun
use web, ui

derive body
    return read['notes.txt']

view notes[]
    return p[body]

page['/', notes]
serve[3000]
```
