# Files, JSON, frames and databases

## Files and requests

Each answers a failure when it fails. Keep the answer where you mean to go on;
on a line of its own a failure stops the program.

```crow
use io

write['prices.csv', 'sym,px
AAPL,191.5
MSFT,415.2']
for row in csv['prices.csv']              --- a list of maps, every cell text
    log['`row.sym` at `float[row.px] + 1`']
log[len[lines['prices.csv']]]

missing = read['no_such.txt']
log[missing.ok, missing.kind]
rm['prices.csv']
```

```text
AAPL at 192.5
MSFT at 416.2
3
false io
```

`read` and `write` also take a URL and `s3://bucket/key`, and those reach the
real thing: never from a test. A request says more:

```crow,norun
key = env['API_KEY', '']
if key eq ''
    halt['set API_KEY']
r = request['https://api.example.com/items', method = 'POST', body = encode[map[name = 'ada']],
    headers = map[authorization = 'Bearer `key`']]
if not r.ok or r.status gte 400
    halt['the request failed']
items = json[r.body]
```

## JSON

`json[text]` answers a parsed value, whose kinds are known only when it runs.
Read each part as what it should be, and ask whether it was:

```crow
struct Item [name, qty]

fn item_of[row]
    qty = int[row.qty]
    if not qty.ok
        return error['`str[row.name]` has no quantity', 'validation']
    return Item[str[row.name], qty]

data = json['{"items": [{"name": "nut", "qty": 4}, {"name": "bolt"}]}']
for row in data.items
    it = item_of[row]
    if it.ok
        log['`it.qty` of `it.name`']
    else
        log[it.reason]
log[encode[map[done = true]]]
```

```text
4 of nut
bolt has no quantity
{"done":true}
```

## Frames

`use frame` gives tables with named columns. Think in whole columns, not in
loops over rows.

```crow
use frame, math

f = frame.new[sym = ['AAPL', 'MSFT', 'AAPL'], qty = [100, 50, 40], px = [191.5, 415.2, 193.1]]
f.cost = f.qty .* f.px                        --- .* is item by item
big = f[f.qty gt 45 and f.cost lt 20000]      --- a mask picks rows
log[big.sym]

per = group[f, 'sym', ['qty', 'sum'], ['px', 'mean']]
    then sort['qty_sum', desc = true]         --- columns are named for what they hold
for i in range[len[per]]
    log['`per.sym[i]`: `per.qty_sum[i]`']

names = frame.new[sym = ['AAPL', 'MSFT'], name = ['Apple', 'Microsoft']]
log[join[f, names, 'sym'].name, sum[f.qty]]
```

```text
['AAPL']
AAPL: 140
MSFT: 50
['Apple', 'Microsoft', 'Apple'] 190
```

`frame.load['trades.parquet']` and `save[f, 'out.csv']` choose the format by
the extension: CSV, JSON or Parquet. An empty cell is missing and stops
arithmetic that meets it: `fill[f, 'qty', 0]` first. `crow guide frame` has the
rest, windows and as-of joins among them.

## Databases

`use db` takes SQL as it is, for SQLite, Postgres and ClickHouse. `query` is
the one verb and answers a frame.

```crow
use db

conn = connect['sqlite://:memory:']
query[conn, 'CREATE TABLE IF NOT EXISTS accounts (name TEXT PRIMARY KEY, balance INTEGER)']
query[conn, 'INSERT INTO accounts VALUES (?, ?)', ['ada', 100]]
query[conn, 'INSERT INTO accounts VALUES (?, ?)', ['bob', 50]]

fn transfer[tx]                               --- all of it lands, or none
    query[tx, 'UPDATE accounts SET balance = balance - 30 WHERE name = ?', ['ada']]
    query[tx, 'UPDATE accounts SET balance = balance + 30 WHERE name = ?', ['bob']]

moved = transact[conn, transfer]
log[moved.ok]
rows = query[conn, 'SELECT name, balance FROM accounts WHERE name IN ? ORDER BY name', [['ada', 'bob']]]
log[rows.name, rows.balance[1]]

bad = query[conn, 'SELECT nope FROM accounts']
log[bad.kind, bad.reason]
```

```text
true
['ada', 'bob'] 80
db no such column: nope in SELECT nope FROM accounts at offset 7
```

- **Values go in by `?`**, in a list, always; never through backticks in the
  SQL. A list for `IN ?` is one item of that list.
- **An `if` cannot guard a rule between two programs.** "Insert unless it is
  there" needs a unique index: the loser's insert then answers a failure of
  kind `conflict`. `crow check --db sqlite://dev.db file.co` finds these and
  names the fix. Give it a development database, never a live one.
- **The `CREATE TABLE` statements are the schema.** Run from source, a program
  adds a column its tables lack; a built one stops and prints the SQL.
  `crow db diff` drafts the migration, `crow db apply <dir> <url>` runs it.
- `insert[conn, 'orders', f]` loads a whole frame.
- Take the address from the environment, and open a connection once at the top.
