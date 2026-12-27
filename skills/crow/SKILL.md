---
name: crow
description: How to write, test and fix programs in Crow, the indentation-based language of .co files, where a call takes square brackets and an operator is a word (`len[xs] gt 0`). Use it whenever a task reads, writes, reviews or debugs a .co file or a crowfile, or asks for a Crow script, web page, data frame, database query or package.
---

# Writing Crow

Crow reads like a small Python and is not one. It interprets or compiles the
same program with the same output, and it refuses most habits of other
languages before anything runs, in words that say what to write instead.
Believe the refusal over your memory of any other language.

Three things catch everyone on the first day:

- **A call takes square brackets**: `log[x]`, `sqrt[9]`, `double[5]`.
  Parentheses only group arithmetic.
- **Operators are words**: `eq ne lt gt lte gte and or not in`.
- **A value is changed by assigning the new one**: `xs = push[xs, 4]`.

This page is enough for most programs. `crow guide <topic>` prints a further
page (the list is at the end), always the one that matches the crow installed.

## The loop

1. **Edit.** Write a function together with its `test` block, which stands
   right under it.
2. **`crow test file.co`** after every edit. It refuses what does not
   compile, runs the test blocks and nothing else of the program, and takes
   well under a second. A file with no test blocks passes and says so: that
   proves only that nothing ran.
3. **Refused?** Read the whole message: it names the file, line and column,
   and what to write. `crow fix file.co` makes the changes a message spells
   out (an operator's word, a missing `use`, a misspelled name), lists each,
   and prints what is left for you. Read what it changed.
4. **Run it.** `crow run -i file.co` starts at once; `crow run file.co`
   compiles first and prints the same.
5. **At the end, `crow fmt file.co` and `crow check --strict file.co`.**
   `check` adds what you did not write: edge cases for pure functions, the
   hazards of a live page, and what changed in the app since the last accepted
   check. `--strict` exits 1 on any finding. Mend the cause; run
   `crow check --accept` only for a change you meant, and commit
   `.crow/baseline/` with it.

In a project (a folder with a `crowfile`) each command works without a file
name, on the crowfile's entry. A program that calls `serve[…]` does not
return: test its pages with `app[…]` in a test block (`crow guide tests`),
and if you do start one, end it with `crow stop`.

Don't look a builtin's arguments up in memory. `crow guide math` (or `core`,
`frame`, `db`, `web`…) prints every signature of the module, generated from
the compiler's own tables.

## Tests never reach a real service

A test, a trial run or a stress program works on a stand-in: a temporary
file, `sqlite://:memory:`, a small server of your own on this machine. It
never opens a live database, a cloud bucket, a paid API or someone's mailbox,
not even to read. Where the stand-in's address comes from the environment,
stop before anything is sent if it is not set or not local:

```crow
fn stand_in[url]
    if url eq ''
        return error['set TEST_DB to a database on this machine', 'config']
    if 'localhost' not in url and url ne 'sqlite://:memory:'
        return error['TEST_DB is not on this machine', 'config']
    return url
test[]
    stand_in[''].kind eq 'config'
    stand_in['postgres://db.example.com/live'].kind eq 'config'
    stand_in['postgres://localhost/scratch'].ok

url = stand_in[env['TEST_DB', 'sqlite://:memory:']]
if not url.ok
    halt[url.reason]
log[url]
```

```text
sqlite://:memory:
```

Three commands can reach a server without looking as if they do. `crow test`
opens the connections written at the top of a file whose tests open its page.
Compiling asks the databases a program connects to what its queries return;
`CROW_NO_DESCRIBE=1` stops that. `crow check --record-fixtures` reads the real
servers on purpose, so ask the person first. `crow test --fixtures` is the
safe one: it answers from what was recorded and reaches no server.

## The language on one page

Values and text:

```crow
--- a comment runs from three dashes to the end of the line
name = 'ada'                 --- text: single quotes only
count = 3                    --- an int, of any size
price = 2.5
ready = true                 --- lowercase
a, b = 1, 2                  --- several names, a value each

log['hello `name`, `count + 1` left']     --- backticks hold any expression
log[7 / 2, 7 / 2.0, 7 % 2, 2 ^ 10]        --- two ints divide to an int
log[upper[name], len[name], name[0], 'da' in name]
log[int['42'] + 1, float['2.5'], str[7]]  --- text is never read as a number for you
log[join[split['a b c', ' '], '-']]       --- text is built by backticks or join, never +
```

```text
hello ada, 4 left
3 3.5 1 1024
ADA 3 a true
43 2.5 7
a-b-c
```

Functions, choices and loops:

```crow
fn grade[score, pass = 50]        --- a named option has a default
    if score gte 90
        return 'high'
    else if score gte pass
        return 'pass'
    else
        return 'fail'

fn area[w, h]
    w * h                         --- the last expression is the answer

log[grade[70], grade[70, pass = 80], area[3, 4]]

total = 0
for i in range[4]                 --- 0 1 2 3
    total = total + i
log[total]

n = 1
while true                        --- break and continue belong to while alone
    n = n * 2
    if n gt 50
        break
log[n]

squares = for x in [1, 2, 3]      --- a for that is assigned collects its last line
    x * x
evens = for x in range[6]         --- under an if, it collects where the if holds
    if x % 2 eq 0
        x
log[squares, evens]
```

```text
pass fail 12
6
64
[1, 4, 9] [0, 2, 4]
```

Lists, maps and records:

```crow
xs = [3, 1, 2]                    --- one kind of item
xs = push[xs, 9]                  --- answers a new list: assign it
log[xs[0], xs[-1], len[xs], sort[xs], slice[xs, 1, 3], 9 in xs]
for i in range[len[xs]]           --- an item with its position
    if i lt 2
        log['`i`: `xs[i]`']

ages = map[ada = 36, bob = 41]    --- one kind of value, looked up by key
ages = set[ages, 'cy', 7]
if 'dee' not in ages              --- ask first: reading a missing key stops the program
    log['no dee']
for who in keys[ages]
    log['`who` is `ages[who]`']

struct Bird [name, wing]          --- fields of different kinds
b = Bird['rook', 0.9]
b.wing = 0.95
log[b.name, b.wing]

fn is_big[x]
    return x gt 2
log[find[xs, is_big], any[xs, is_big], all[xs, is_big]]   --- a function by its name
```

```text
3 9 4 [1, 2, 3, 9] [1, 2] true
0: 3
1: 1
no dee
ada is 36
bob is 41
cy is 7
rook 0.95
3 true false
```

A failure is a value, never an exception. Every value has `.ok`; a failed one
has `.reason` and `.kind`:

```crow
fn parse_qty[text]
    n = int[text]                 --- where int[] fails, the next line hands that failure on
    if n lte 0
        return error['`n` is not a quantity', 'validation']
    return n
test[]
    parse_qty['5'] eq 5
    parse_qty['-1'].kind eq 'validation'
    not parse_qty['five'].ok

q = parse_qty['five']
if q.ok
    log[q]
else
    log['`q.kind`: `q.reason`']
```

```text
parse: cannot convert 'five' to int
```

Modules, files, time and exact numbers:

```crow
use math                          --- math's names are bare after this line
use frame as fr                   --- under a name of its own: fr.new[…], and nothing bare

log[sum[[1.0, 2.0, 3.0]], mean[[1.0, 2.0]], floor[2.7]]
f = fr.new[sym = ['A', 'B'], qty = [10, 20]]
log[f.qty[1], len[f]]

write['note.txt', 'kept']         --- on a line of its own, a failure stops the program
log[read['note.txt']]
gone = rm['note.txt']             --- assigned, it can be asked: gone.ok
log[gone.ok, read['note.txt'].kind]

data = json['{"n": 2, "tags": ["a"]}']     --- a parsed value: read each part as its kind
log[int[data.n] + 1, str[data.tags[0]], encode[map[a = 1]]]

t = moment[2026, 7, 14, hour = 9, tz = 'Europe/London']
log[t.weekday, fmt[t + 3600, style = 'time'], decimal['0.1'] + decimal['0.2']]
```

```text
6 1.5 2
20 2
kept
true io
3 a {"a":1}
2 10:00:00 0.3
```

## Habits Crow refuses

Each row is checked against the compiler: the left column is refused, the
right column runs under these lines.

```crow
use math
xs = [3, 1, 2]
word = 'crow'
total = 0
found = true
ages = map[ada = 36]

fn double[x]
    return x * 2
```

| From another language | In Crow | |
|---|---|---|
| `print(total)` | `log[total]` | |
| `double(2)` | `y = double[2]` | brackets for every call |
| `xs.append(4)` | `xs = push[xs, 4]` | a function takes its value first |
| `push[xs, 4]` | `xs = push[xs, 4]` | an answer nobody keeps is refused |
| `y = word.upper()` | `y = upper[word]` | values have fields, never methods |
| `y = len(xs)` | `y = len[xs]` | |
| `y = xs[1:]` | `y = slice[xs, 1, len[xs]]` | |
| `s = "text"` | `s = 'text'` | |
| `s = f'hi {word}'` | ``s = 'hi `word`'`` | |
| `s = 'a' + word` | ``s = 'a`word`'`` | or `join[parts, '']` |
| `s = 'ab' * 3` | `s = repeat['ab', 3]` | |
| `y = '1' eq 1` | `y = int['1'] eq 1` | |
| `total += 1` | `total = total + 1` | |
| `total++` | `total = total + 1` | |
| `y = total == 1` | `y = total eq 1` | `ne lt gt lte gte` the same way |
| `y = found && total eq 0` | `y = found and total eq 0` | |
| `y = !found` | `y = not found` | |
| `y = 0 lt total lt 3` | `y = 0 lt total and total lt 3` | |
| `y = total ** 2` | `y = total ^ 2` | |
| `y = 7 // 2` | `y = 7 / 2` | two ints divide to an int |
| `x = True` | `x = true` | |
| `x = None` | `x = error['not found']` | no null: ask `x.ok` |
| `if total:` `    log[1]` | `if total ne 0` `    log[1]` | no colon, and a condition is a bool |
| `if xs` `    log[1]` | `if len[xs] gt 0` `    log[1]` | |
| `if word` `    log[1]` | `if word ne ''` `    log[1]` | |
| `x = 1 if found else 2` | `x = 2` `if found` `    x = 1` | |
| `def half(x):` `    return x / 2` | `fn half[x]` `    return x / 2` | |
| `fn half[x: int]` `    return x / 2` | `fn half[x]` `    return x / 2` | kinds are worked out, never written |
| `f = lambda x: x + 1` | `fn f[x]` `    x + 1` | then hand `f` by its name |
| `ys = [double[x] for x in xs]` | `ys = for x in xs` `    double[x]` | |
| `ys = map[double, xs]` | `ys = for x in xs` `    double[x]` | `map[…]` makes a dictionary |
| `for i, x in xs` `    log[x]` | `for i in range[len[xs]]` `    log[i, xs[i]]` | |
| `for c in word` `    log[c]` | `for c in split[word, '']` `    log[c]` | |
| `for k in ages` `    log[k]` | `for k in keys[ages]` `    log[k]` | |
| `for x in xs` `    break` | `i = 0` `while i lt len[xs]` `    break` | or `find`, `any`, `all` |
| `ages = {'ada': 36}` | `ages = map[ada = 36]` | |
| `m = map[a = 1, b = 'x']` | `struct Pair [a, b]` `m = Pair[1, 'x']` | a map holds one kind of value |
| `del ages['ada']` | `ages = del[ages, 'ada']` | |
| `y = ages.get['bob', 0]` | `y = 0` `if 'bob' in ages` `    y = ages.bob` | |
| `a, b = double[2]` | `r = [1, 2]` `a = r[0]` | a list is not taken apart into names |
| `x = 5` `x = 'five'` | `x = 5` `x_text = 'five'` | a variable keeps its kind |
| `import math` | `use math` | |
| `from math import sin` | `use math` | |
| `class Dog:` `    pass` | `struct Dog [name, age]` | and functions that take one |
| `try:` `    log[1]` | `r = read['no_such.txt']` `if not r.ok` `    log[r.reason]` | |
| `raise ValueError('x')` | `failed = error['x', 'value']` | `return error[…]` from a function |
| `with open('x') as f` | `r = read['x']` | |
| `# a note` | `--- a note` | |

## What runs and may surprise you

- **A function sees no top-level variable.** It sees its parameters, its own
  names and other functions. Hand it what it needs. (The views and handlers of
  a page are the exception: they read and write the page's facts.)
- **A failure met by a decision travels.** `if n gt 3` on a failed `n` returns
  that failure from the function, or stops the program at the top level. Ask
  `.ok` where you mean to go on.
- **A parameter never holds a failure.** A call handed one is that failure and
  its body does not run, so ask `.ok` before the call.
- **`7 / 2` is 3.** Write one of them as a float for 3.5.
- **`*` between two lists of numbers is matrix multiplication.** Item by item
  is `.*`, and `./` and `.^`; a list times one number is what it looks like.
- **A collecting `for` runs its items in parallel** when the body only
  computes. Collect, then print.
- **`{` and `}` in text are plain characters.** `'{total}'` prints as written.
- **A builtin's name is taken**: `log`, `map`, `set`, `range`, `find`,
  `sort`, `min`, `max`, `keys`, `values`, `type`, `input` cannot name a
  variable, and `use math` takes `sum`, `mean`, `e` and `pi` too. Pick another
  name, or import under one: `use math as m`.
- **`ok`, `reason`, `kind` and `trace`** ask about a failure on every value,
  so no field may have those names.
- **Each file imports for itself.** What `main.co` uses, `lib/part.co` does
  not have, and the other way round. Your own files are reached by name:
  `use lib.part`, then `part.half[3]`.

## Style a Crow reader expects

- Small functions that take what they need and answer a value, each with its
  test block. Keep reading files, asking databases and printing at the edges.
- No helper that exists only for a test: a test calls the real functions.
- One comment above a function that says what it answers, in plain words.
- `then` feeds a value on as the next call's first argument, one step a line:

```crow
use frame

sales = frame.new[sym = ['A', 'B', 'A'], qty = [5, 9, 7]]
top = group[sales, 'sym', ['qty', 'sum']]
    then sort['qty_sum', desc = true]
    then head[1]
log['`top.sym[0]` sold `top.qty_sum[0]`']
```

```text
A sold 12
```

## Further pages

`crow guide <topic>`, or the file of that name under `reference/`:

| Topic | When to read it |
|---|---|
| `refusals` | a message you do not follow: the refusals about kinds, names and failures, each with its mend |
| `tests` | test blocks, laws over generated inputs, driving a page, recorded fixtures |
| `data` | files, JSON, frames and databases |
| `pages` | a web page, its handlers, routes and layout |
| `packages` | the crowfile, installing a package, and Raven, Magpie, Pie and Lory |
| `core` `math` `io` `frame` `db` `web` `ui` `chart` `doc` `bits` `memory` `sys` | every builtin of the module with its signature |

`crow help` lists the commands. The Crow Book and the language specification
are under `docs/` of Crow's repository.
