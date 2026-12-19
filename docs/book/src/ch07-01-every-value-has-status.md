# Every Value Has Status

All values — not a special error type, *all* of them — carry four pieces
of metadata: `.ok`, `.reason`, `.kind`, and `.trace`. A successful value
answers boringly, and auto-unwraps so you never think about the wrapper:

```crow
n = int['42']
log[n]
log[n.ok]
log[n + 8]
```

```text
42
true
50
```

A failure is the same shape with a different story:

```crow
bad = int['oops']
log[bad.ok]
log[bad.reason]
```

```text
false
cannot convert 'oops' to int
```

You can also make one deliberately — this is Crow's `raise`, except
nothing is thrown; you just return it:

```crow
down = error['price feed is down', 'network']
log[down.ok]
log[down.reason]
log[down.kind]
```

```text
false
price feed is down
network
```

`.kind` is a category for programmatic handling (`'parse'`, `'io'`,
`'network'`); `.trace` accumulates the path a failure traveled, for
debugging.

One value never has a status to ask: a function's parameter. A failure
never enters a function — a call handed one *is* that failure, and the
body never runs — so a parameter's `.ok` could only ever be `true`, and a
branch handling its failure would handle one that already went past.
Asking is refused before the program runs:

```crow,error
fn doubled[n]
    if not n.ok        --- error: 'n' is a parameter, and a parameter never holds a failure
        return 0
    return n * 2

log[doubled[int['4']]]
```

Ask where the value is made instead, before it is handed on:

```crow
n = int['oops']
if not n.ok
    log['not a number: `n.reason`']
```

```text
not a number: cannot convert 'oops' to int
```
