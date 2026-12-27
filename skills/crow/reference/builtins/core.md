# core: every builtin's signature

These need no `use`.

## Core

- `log[value]` (values…) → nothing. Print a value to stdout, as it shows.
- `range[stop]` (int) → list of ints. Array of ints from 0 to stop (exclusive).
- `range[start, stop]` (int, int) → list of ints. Array of ints from start to stop (exclusive).
- `range[start, stop, step]` (int, int, int) → list of ints. Array of ints with custom step.
- `map[]` () → map. Create an empty map.
- `map[keys, values]` A map from a list of keys and a list of values, in order.
- `assert[cond]` Halt with error if condition is falsy.
- `assert[cond, msg]` Halt with custom error message.
- `error[reason]` Create an error-value with the given reason.
- `error[reason, kind]` Create an error-value with reason and category.
- `cpu[n]` Set thread count for parallel loops.
- `gpu[n]` Set GPU count (`gpu[]` for all GPUs).

## Math

- `abs[n]` (int) → int; (number) → number; (decimal) → decimal; (fraction) → fraction. Absolute value.
- `sqrt[n]` (number) → number; (decimal) → decimal, can fail with 'math'. Square root (returns float).
- `floor[n]` (int|number|decimal|fraction) → int. Floor (returns int).
- `ceil[n]` (int|number|decimal|fraction) → int. Ceiling (returns int).
- `round[n]` (int|number|decimal|fraction) → int. Round to nearest int, a half away from zero (`round[2.5]` is `3`, `round[-2.5]` is `-3`).
- `base ^ exp` Exponentiation (use `^` operator).
- `min[a, b]` (int, int) → int; (number, number) → number; (decimal, decimal) → decimal; (fraction, fraction) → fraction; (moment, moment) → moment. Minimum of two numbers — NaN where either is.
- `max[a, b]` (int, int) → int; (number, number) → number; (decimal, decimal) → decimal; (fraction, fraction) → fraction; (moment, moment) → moment. Maximum of two numbers — NaN where either is.

## Strings

- `split[s, delim]` (text, text) → list of text. Split string into array.
- `trim[s]` (text) → text. Remove leading/trailing whitespace.
- `replace[s, old, new]` (text, text, text) → text. Replace all occurrences.
- `occurs[s, part]` (text, text) → int. How many times `part` occurs in `s`, not overlapping, as Python's `str.count` counts (`occurs['aaaa', 'aa']` is 2; a part that cannot overlap itself counts every place it is).
- `translate[s, from, to]` (text, text, text) → text. Each character of `from` in `s` replaced by the character at its place in `to`, all in one pass.
- `upper[s]` (text) → text. Convert to uppercase.
- `lower[s]` (text) → text. Convert to lowercase.
- `starts[s, prefix]` (text, text) → bool. Check if string starts with prefix.
- `ends[s, suffix]` (text, text) → bool. Check if string ends with suffix.
- `join[arr, sep]` (list, text) → text. Join array elements into string.
- `repeat[s, n]` (text, int) → text. Repeat string `n` times.
- `fmt[x, ...]` (number|text|bool|moment|decimal|fraction) → text, can fail with 'time'; options `decimals = -1`, `commas = false`, `width = 0`, `align = ''`, `fill = ' '`, `percent = false`. Format a value with named arguments (see Formatting).
- `reverse[s]` (list) → list; (text) → text; (tensor) → tensor. Reverse a string.

## Formatting

- `decimals = n` Fixed decimal places (numbers). Default off.
- `commas = true` Thousands separators. Default false.
- `width = n` Minimum width (pads with `fill`). Default off.
- `align = 'left'/'right'` Alignment within width. Default numbers right, strings left.
- `fill = c` Pad character (`'0'` pads a negative number between its sign and its digits). Default `' '`.
- `percent = true` Multiply by 100, append `%` (numbers). Default false.

## Conversion

- `int[value]` (int|number|decimal|fraction|bool|moment|text) → int, can fail with 'parse'. Convert to int: a float is cut toward zero (the whole number it holds, every digit, past 64 bits; an infinite float stops), a decimal or a fraction toward zero, a bool is 1 or 0, text is parsed as written.
- `float[value]` (int|decimal|fraction|number|bool|moment|text) → number, can fail with 'parse'. Convert to float, as `int` reads its value.
- `decimal[value]` (text|int|number|decimal) → decimal, can fail with 'parse'. An exact base-ten number (Numbers That Keep Every Digit).
- `fraction[n, d]` (int, int) → fraction, can fail with 'math'. The exact ratio n/d in lowest terms, its sign on the top (`fraction[2, -4]` is `-1/2`).
- `str[value]` (value) → text. The text a value shows as, as `log` shows it (`str[[1, 2]]` is `'[1, 2]'`).
- `type[value]` Type name as string: `'int'`, `'float'`, `'str'`, `'bool'`, `'array'`, `'map'`, `'fn'`, `'none'`, `'error'`, `'frame'`, `'sparse'`, `'db'`, or struct name.

## Collections

- `len[x]` (list|text|map|tensor|frame|bytes) → int. Length of a list, of text (in characters), of a map (its entries), of a tensor (what a loop walks and an index reads: a vector's numbers, a matrix's rows — `len[flatten[m]]` counts every number), of a frame (its rows), of a frame's column (its cells, a missing one too).
- `push[arr, value]` (list, value) → list; (tensor, tensor) or (tensor, number) → tensor. Return new array with value appended.
- `pop[arr]` (list) → list; (tensor) → tensor. Return new array without last element.
- `concat[a, b]` (list, list) → list; (text, text) → text; (tensor, tensor) → tensor; options `axis = int`. Return new array merging two arrays.
- `concat[a, b, axis]` (tensor, tensor, int) → tensor. Concatenate two tensors along an axis, written as a number or named (`axis = k`).
- `sort[arr]` (list of ints) → list of ints; (list of numbers) → list of numbers; (list of text) → list of text; (list of fractions) → list of fractions; (list of decimals) → list of decimals; (tensor) → tensor. Return new sorted array: numbers ascending, NaN last.
- `reverse[arr]` (list) → list; (text) → text; (tensor) → tensor. Return new reversed array.
- `any[arr, pred]` (list, function) → bool. True if any element passes the predicate (parallel, early exit).
- `all[arr, pred]` (list, function) → bool. True if every element passes (parallel, early exit).
- `find[arr, pred]` (list, function) → value; (text, text) → match, can fail with 'find'. First element passing the predicate.
- `slice[arr, start, end]` (list, int, int) → list; (text, int, int) → text; (tensor, int, int) → tensor. Elements from `start` to `end` exclusive, each counted from the end when negative and then clamped to the array.

## Map Operations

- `keys[m]` (map) → keys (text or ints). The map's keys as they are.
- `values[m]` (map) → list. Array of map values.
- `set[m, key, value]` (map, key (text or an int), value) → map. Return new map with entry added/updated.
- `del[m, key]` (map, key (text or an int)) → map. Return new map with entry removed (a key of the other kind is refused).

## I/O

- `read[path]` (text) → text, can fail with 'io'; options `headers = map[]`, `query = map[]`, `timeout = 0.0`. The text of a file, a URL or an S3 object (error-value on failure; Files, URLs and S3).
- `write[path, content]` (text, text) → text, can fail with 'io'. Write text to a file or an S3 object (error-value on failure).
- `exists[path]` (text) → bool. Check if file/directory exists (returns bool).
- `mkdir[path]` (text) → text, can fail with 'io'. Create directory (and parents).
- `ls[path]` (text) → list of text, can fail with 'io'. List directory entries as sorted array of strings.
- `rm[path]` (text) → text, can fail with 'io'. Remove file or directory (recursive).
- `mv[src, dst]` (text, text) → text, can fail with 'io'. Move/rename file or directory.
- `cp[src, dst]` (text, text) → text, can fail with 'io'. Copy file.
- `args[]` () → list of text. CLI arguments as array of strings.
- `input[]` () → text, can fail with 'io'. Read a line from stdin (error-value on failure).
- `input[prompt]` (text) → text, can fail with 'io'. Print prompt, then read a line (error-value on failure).

## JSON

- `json[str]` (text) → JSON value, can fail with 'parse'. Parse JSON string into a Crow value (error-value on failure).
- `encode[value]` (value JSON can hold) → text. Encode a Crow value as a JSON string.

## System

- `rand[]` () → number. Random float in [0, 1) from the program's RNG.
- `rand[n]` (int) → int. Random int between 0 and n-1 (n must be positive).
- `rand[min, max]` (int, int) → int. Random int between min and max (inclusive).
- `sleep[ms]` (int|number) → nothing. Sleep for ms milliseconds (int) or seconds (float).
- `env[name]` (text) → text, can fail with 'env'. Get environment variable (error-value if not set).
- `env[name, default]` (text, number|text|bool) → text. Get environment variable, return default if not set.
- `exit[]` () → nothing. Exit with code 0.
- `exit[code]` (int) → nothing. Exit with given code.
- `halt[reason]` (text) → nothing. Halt the program with the reason, on the line of the call, as a builtin given what it cannot take does.

## Shell

- `shell[cmd]` (text) → command's answer, can fail with 'shell'. Run a shell command; returns a record with `status`, `stdout`, `stderr` (error-value with kind `'shell'` only if the command cannot start).

## Requests

- `request[url]` (text) → request's answer, can fail with 'http'; options `method = 'GET'`, `body = ''`, `headers = map[]`, `query = map[]`, `form = map[]`, `files = map[]`, `save = ''`, `timeout = 0.0`. An HTTP GET; returns a record with `status`, `body` and `headers` (their names in lower case), whatever the status (error-value with kind `'http'` only when no answer came).
- `request[url, method]` (text, text) → request's answer, can fail with 'http'. A request without a body.
- `request[url, method, body]` (text, text, text) → request's answer, can fail with 'http'. A request with a body, as text.
- `headers = map[…]` Its headers: an `authorization`, a `content-type` naming the body's type.
- `query = map[…]` Pairs added to the URL, each name and value URL-encoded, as a reader's are (Files, URLs and S3).
- `form = map[…]` A form, as a browser sends one.
- `files = map[field = path]` Files with the form, as `multipart/form-data`.
- `save = path` Where a success's bytes go.
- `timeout = seconds` How long it waits for its answer.

## Hashing

- `hash[s, algo]` (text, text) → text, can fail with 'hash'. Hash string with algorithm.
- `hash[s, stored]` (text, text) → text, can fail with 'hash'. Hash `s` the way the password hash `stored` was made.

## Encodings

- `encode[text, scheme]` (text, text) → text. Text written so something else can carry it.
- `decode[text, scheme]` (text, text) → text, can fail with 'parse'. The text `encode[…, scheme]` was given.

## Regex

- `matches[s, pattern]` (text, text) → bool, can fail with 'regex'. Check if string matches regex pattern (returns bool).
- `find[s, pattern]` (list, function) → value; (text, text) → match, can fail with 'find'. The first match, as a record whose `groups` holds the whole match followed by each capture group.
- `sub[s, pattern, replacement]` (text, text, text) → text, can fail with 'regex'. Replace all regex matches with replacement string, in which `$1` is the match's first group (`$0` the whole of it), `$name` or `${name}` a group by its name, and `$$` a dollar sign.

## Moments

- `now[]` () → moment. The current moment, in UTC.
- `moment[text]`, `moment[text, tz = zone]` (text|moment|number) → moment, can fail with 'time'. A moment read from ISO 8601 text.
- `moment[year, month, day, hour = 0, minute = 0, second = 0, tz = 'UTC']` (int, int, int) → moment, can fail with 'time'. A moment from its parts in a zone, the zone's offset at that instant kept.
- `moment[t, tz = zone]` (text|moment|number) → moment, can fail with 'time'. The same instant in another zone.
- `moment[seconds]`, `moment[t]` (text|moment|number) → moment, can fail with 'time'. The moment `seconds` after the epoch, in UTC (the reverse of `float[t]`).
- `t.year`, `.month`, `.day`, `.hour`, `.minute`, `.second`, `.weekday`, `.offset` Its fields, read in its own zone, as ints.
- `str[t]` (value) → text. Its ISO 8601 text — `2026-07-14T13:30:00Z`, `2026-07-14T09:30:00-04:00`, a bare date at midnight UTC, a fraction where there is one, a year outside 0 to 9999 with its sign and four digits or more (`-0005-06-01`, `+10000-01-01`).
- `fmt[t, style = 'iso' | 'date' | 'time' | 'datetime', tz = zone]` (number|text|bool|moment|decimal|fraction) → text, can fail with 'time'. The moment rendered in a style, in its own zone or in `tz`.
- `float[t]`, `int[t]` (int|decimal|fraction|number|bool|moment|text) → number, can fail with 'parse'; (int|number|decimal|fraction|bool|moment|text) → int, can fail with 'parse'. Seconds since the epoch, as a number.
- `bucket[t, seconds]` (moment, number) → moment. The start of the bucket `t` falls in, `seconds` wide.
- `t + s`, `t - s` The moment `s` seconds on or back, in its zone (`s` an int or a float).
- `t2 - t1` The seconds between two moments, a float.
- `t1 lt t2`, `eq`, `ne`, `gt`, `gte`, `lte` Compared by instant: two moments of one instant are equal whatever zone each was written in.
- `min[a, b]`, `max[a, b]` (int, int) → int; (number, number) → number; (decimal, decimal) → decimal; (fraction, fraction) → fraction; (moment, moment) → moment. The earlier of two moments, the later.

## Freshness: captured

- `captured[x]` The moment `x` was read from outside (a moment, so ordinary arithmetic applies).

## Also

- `later[…]` (function, values…) → nothing.
- `running[…]` (function) → bool.
- `chart`, `grad`, `notice`, `test`

Generated by `crow test --docs --write` from the compiler's tables and the language specification. Edit those, not this page.
