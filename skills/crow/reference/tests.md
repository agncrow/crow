# Testing Crow programs

Tests are part of the language: no framework, no test folder, no import. A
`test` block stands in the file it tests, is left out of every build, and
runs under `crow test file.co`.

## A function's own block

Right under the function, with a generated input for each name in brackets:

```crow
fn fee[notional]
    if notional lt 0
        return error['negative notional', 'validation']
    return max[1.0, notional * 0.001]
test[n]
    fee[50000.0] eq 50.0              --- a truth: checked once
    fee[100.0] eq 1.0
    fee[-5.0].kind eq 'validation'    --- a failure is a value: ask its kind
    if n gte 0.0
        fee[n] gte 1.0                --- a law: checked for many values of n

log[fee[2000.0]]
```

```text
2
```

- Every line that is a bool must hold. A line that compares nothing (`fee[5.0]`
  alone) is no test, and a block that reaches no truth fails.
- Write the examples first: a usual case, each edge, each failure.
- Write a law where the subject has one: encoding then decoding gives the
  original, doubling the quantity doubles the price, the answer is never below
  the floor. The `if` says which inputs it is about.
- A failing law names the input it failed at. Keep that input as an example
  once you have mended the cause.

## A test of several steps

A `test` with a name stands anywhere at the top level. Inside it, `assert`
states each step:

```crow
fn take[stock, item, n]
    if item not in stock
        return error['no `item` in stock', 'stock']
    if stock[item] lt n
        return error['only `stock[item]` `item` left', 'stock']
    return set[stock, item, stock[item] - n]

test taking_stock[]
    s = map[apples = 10]
    after = take[s, 'apples', 4]
    assert[after.apples eq 6]
    assert[s.apples eq 10]
    short = take[after, 'apples', 100]
    assert[not short.ok and short.kind eq 'stock']
    assert[take[s, 'pears', 1].reason eq 'no pears in stock']
```

A test never needs a function of its own: call the program's functions, and
keep the setup in the block. If a function is hard to test because it reads a
file or a database in its middle, split it: one function that takes the data
and answers, tested here, and one short one that fetches.

## With a database

`sqlite://:memory:` is a database of the test's own, gone when it ends:

```crow
use db

fn setup[conn]
    query[conn, 'CREATE TABLE orders (id INTEGER PRIMARY KEY, sym TEXT, qty INTEGER)']

fn place[conn, sym, qty]
    if qty lte 0
        return error['a quantity is above 0', 'validation']
    made = query[conn, 'INSERT INTO orders (sym, qty) VALUES (?, ?) RETURNING id', [sym, qty]]
    return made.id[0]

test placing[]
    conn = connect['sqlite://:memory:']
    setup[conn]
    assert[place[conn, 'AAPL', 100] eq 1]
    assert[place[conn, 'MSFT', 0].kind eq 'validation']
    rows = query[conn, 'SELECT sym, qty FROM orders']
    assert[len[rows] eq 1 and rows.qty[0] eq 100]
```

## A page, without a browser

`app[view]` opens a session on a page. Its facts are fields of the session:

```crow
use web, ui

name = ''
said = ''

fn greet[]
    said = 'Hello, `name`'

view hello[]
    return stack[
        field['Name', name, id = 'name'],
        button['Greet', click = greet, id = 'greet'],
        p[said, id = 'out']
    ]

test greeting[]
    s = app[hello]
    change[s, '#name', 'Ann']                          --- type into the field
    click[s, '#greet']                                 --- press the button
    assert[s.said eq 'Hello, Ann']
    assert[elements[s, '#out'][0].text eq 'Hello, Ann']
    assert['Hello, Ann' in html[s]]

test on_a_phone[]
    s = app[hello, width = 390]
    assert[fits[s, 390]]

page['/', hello]
log['hello defined']
```

```text
hello defined
```

| Verb | What it does |
|---|---|
| `click[s, '#id']`, `click[s, handler]` | presses what the id names, or runs the handler |
| `change[s, '#id', v]`, `change[s, 'fact', v]` | types into a field, or sets the fact it is bound to |
| `change[s, 'now', t]` | moves the test's clock, which moves for nothing else |
| `html[s]`, `elements[s, 'div.card button']` | the page as text; the elements a selector matches, each with `tag`, `text`, `class` and its attributes |
| `box[s, sel]`, `style[s, sel]`, `fits[s, width]` | where things stand, their colours and sizes, whether anything overflows |
| `downloads[s]` | the files the page handed out |

Two sessions in one test are two readers. `later[f]` runs at once in a test. A
click that fails answers the failure and leaves the session as it was:
`r = click[s, save]`, then `not r.ok`. Prefer ids: a test that presses
`'#greet'` breaks when the button loses its handler.

## Recorded answers

A page that reads a real server is tested from a recording:

- `crow check --record-fixtures file.co` runs the tests against the real
  databases and services, once, and keeps what each query and request answered
  under `.crow/fixtures`. It reaches them, so ask the person before you run it.
  Database writes are recorded, never made.
- `crow test --fixtures file.co` answers from the recording and reaches no
  server. A query or a request the recording lacks fails and is named.

A sqlite file is opened as always under both, so point it at a scratch one.

## What to run

| Command | What it proves |
|---|---|
| `crow test file.co` | your test blocks hold |
| `crow test --compiled file.co` | the pages they open behave the same compiled |
| `crow check --strict file.co` | that, and edge cases, live-page hazards, and no change in the app you did not accept |
| `crow run -i file.co`, then `crow run file.co` | a script prints the same both ways; a difference is a fault in Crow |
