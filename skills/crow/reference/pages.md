# Web pages and routes

A page is a `view` over facts. The server keeps the facts for each reader,
runs the handlers, and sends what changed: no JavaScript, no build step, no
client code to write.

```crow,norun
use web, ui

qty = 10                          --- facts: the top-level names, a copy for each reader
side = 'buy'
sent = 0

derive cost                       --- worked out again when what it reads changes
    return qty * 2.5

fn place[]                        --- a handler: writes facts, all of them or none
    if qty lte 0
        return error['a quantity is above 0', 'validation']
    sent = sent + 1
    notice['sent `side` `qty`']   --- a short message on the page

fn set_qty[n]
    qty = n

view order[]                      --- only shows; it runs whenever the page needs it
    return stack[
        h1['Order'],
        row[field['Quantity', qty, id = 'qty'], select[['buy', 'sell'], side], gap = 'm'],
        p['costs `fmt[cost, decimals = 2]`', class = 'card', id = 'cost'],
        row[
            button['Place', click = place, class = 'primary', id = 'place'],
            button['Hundred', click = set_qty[100], id = 'hundred'],
            gap = 's'
        ],
        gap = 'l'
    ]

fn health[req]                    --- a route's handler: a request in, a response out
    return json[map[status = 'ok']]

route['/health', health]
page['/', order]
serve[3000]

test ordering[]
    s = app[order]
    click[s, '#hundred']
    assert['costs 250.00' in elements[s, '#cost'][0].text]
    click[s, '#place']
    assert[s.sent eq 1]
    change[s, 'qty', 0]
    refused = click[s, place]
    assert[not refused.ok and s.sent eq 1]
```

## Rules

- **Elements are written in a `view`**, never in a `fn`. A view may take
  parameters and call other views.
- **A handler is handed over by name**: `click = place`, or with its arguments,
  `click = set_qty[100]`. The arguments are kept, and the call is made at the
  click.
- **Inputs bind a fact**: `field[label, fact]` (`type = 'date'`, `lines = 3`),
  `select`, `radio` and `tabs` take the options and the fact, `checkbox` and
  `toggle` a label and a bool, `slider` a label and a number. Typing writes the
  fact, as text where the fact is text.
- **A view reads no file and no database.** A `derive` does, for each reader
  when it is needed. What a top-level line reads is read once, at launch, and
  the page then shows the past.
- **Slow work goes through `later[f]`** in a handler: the click returns, `f`
  runs beside it and writes facts when it is done, and `running[f]` is true
  meanwhile. There is no async and no promise.
- **What readers share is a database**, not a fact.

## Layout and looks

Say the arrangement, and write no CSS: `stack`, `row`, `grid`, `overlay` and
`scroll`, with `gap` and `pad` from `'xs'` to `'xl'`, `align`, `justify`,
`width = 'fill'`, `below = 'phone'`. The classes `card`, `stats`, `controls`,
`primary`, `up`, `down` and `stale` are styled in light and dark. What is left
goes in `css/app.css`, which sets the `--crow-…` colours.

Inside a view the HTML elements are functions by their own names (`div`, `p`,
`a`, `table`, `form`…). Their text is escaped for you.

`table[frame, sort = true, page = 50]` shows a frame, and `chart[bars, …]`
draws one: `crow guide ui` and `crow guide chart`.

## Routes

A route's handler is a plain function: it takes the request and answers a
response. It belongs to no reader, so it sees no facts and no top-level name,
and opens what it needs itself. Every `connect` to one address shares one pool.

```crow,norun
use web, db

fn change_order[req]
    n = int[json[req.body].qty]                       --- the body is text
    if not n.ok
        return respond[400, 'qty is a number']
    conn = connect[env['DATABASE_URL', 'sqlite://dev.db']]
    done = query[conn, 'UPDATE orders SET qty = ? WHERE id = ? RETURNING id', [n, int[req.params.id]]]
    if len[done] eq 0
        return respond[404, 'no such order']
    return redirect['/orders']

route['/orders/:id', 'POST', change_order]
serve[3000]
```

A request has `params`, `query`, `headers` and `body`. An answer is `json[…]`,
`text[…]`, `html[…]`, `respond[status, text]` or `redirect[url]`.

## Working on a page

`crow dev app.co` serves with the interpreter and reloads as files change; a
change that breaks the program leaves the last good one up. It does not
return, so run it in the background, and stop it with `crow stop`. Tests with
`app[…]` need none of that: `crow guide tests`.

`crow build app.co` makes one binary that serves the page. `crow build --target
web file.co` makes a page that runs with no server at all.
