# sys: every builtin's signature

After `use sys`. The standard library's own layer: bytes, files, and a connection to a host, for the modules written in Crow and the packages that need a kernel's speed — meant for library code, which any program or package may import.

## sys

- `bytes[text]` (text|int) → bytes. The text's UTF-8 as bytes.
- `text[bytes]` (bytes) → text, can fail with 'parse'. The text the bytes spell in UTF-8.
- `slice[bytes, from, to]` (bytes, int, int) → bytes. The bytes from `from` to `to` (excluded), counted from the end when negative.
- `find[bytes, needle]` (bytes, bytes) → int. Where the needle first occurs, or -1.
- `concat[a, b]` (bytes, bytes) → bytes. The two in order.
- `byte[bytes, i]` (bytes, int) → int. The byte at `i` as an int, counted from the end when negative.
- `bytes[n]` (text|int) → bytes. `n` zero bytes: a buffer a kernel written in Crow writes into by position.
- `set[bytes, i, v]` (bytes, int, int) → bytes. The byte at `i` replaced by `v` (0 to 255), counted from the end when negative.
- `push[bytes, v]` (bytes, int) → bytes. The byte appended (0 to 255).
- `open[host, port, tls, seconds]` (text, int, bool, number) → stream, can fail with 'sys'. A connection to the host's port.
- `listen[host, port]` (text, int) → stream, can fail with 'sys'. A socket listening on the host's port, as a stream that is accepted on (port 0 for one the system picks; `address` says which).
- `accept[listener, seconds]` (stream, number) → stream, can fail with 'sys'. The next connection that arrives, as a stream of its own named by the peer's address, waiting at most the seconds (as long as it takes when 0).
- `address[stream]` (stream) → text. The address a stream is named by.
- `start[command]` (text) → socket, can fail with 'sys'. The process the command names, started under this program.
- `send[stream, bytes]` (stream, bytes) → int, can fail with 'sys'. The bytes written, all of them.
- `recv[stream, most, seconds]` (stream, int, number) → bytes, can fail with 'sys'. Up to `most` bytes as they arrive.
- `close[stream]` (stream) → nothing. The connection let go; every call after is refused.
- `concat[chunks]` (list of bytes) → bytes. A list of bytes joined in order, as one (what a connection read, piece by piece), as `concat[[a, b, c]]` joins pieces written down.
- `file[path]` (text) → bytes, can fail with 'sys'. A file's bytes, as they are.
- `file_lines[path]` (text) → list of text, can fail with 'sys'. A file's lines, read a block at a time.
- `store[path, bytes]` (text, bytes) → nothing, can fail with 'sys'. The bytes written to a file, as they are.
- `random[n]` (int) → bytes. `n` bytes from the operating system's randomness.
- `hex[bytes]` (bytes) → text. The bytes as lowercase hex, two digits each.
- `paint[batch]` (text) → nothing. A batch of WebGL2 calls handed to the page a program built for the web runs in (Building for the web, section 18), which runs them now.
- `frames[f]` (function) → nothing. The page calls `f[frame]` before each frame it shows, from when the top level has run.
- `text[bytes, fill]` (bytes, text) → text. The text the bytes spell, each run that spells none replaced by `fill` (`'�'`, as a browser shows one).
- `hash[bytes, algo]` (bytes, text) → text. The digest as lowercase hex.
- `digest[bytes, algo]` (bytes, text) → bytes. The digest as bytes: `'crc32'` (four bytes), `'sha1'` (a socket's accept key), `'sha256'`, `'sha512'` or `'md5'`.
- `hmac[key, message, algo]` (bytes, bytes, text) → bytes. The keyed digest as bytes.
- `reply[status, body, headers]` (int, text, map) → request's answer. A request's answer from its parts.
- `replaying[]`, `recording[]`, `rehearsing[]` () → bool. Whether a replay answers the requests (`crow test --fixtures`).
- `replayed[method, url, body]` (text, text, text) → request's answer, can fail with 'http'. The request's answer from its fixture.
- `recorded[method, url, body, status, text, headers]` (text, text, text, int, text, map) → nothing, can fail with 'sys'. In a recording, what the request was answered, kept as its fixture under `.crow/fixtures`.
- `answer[status, phrase, headers, body]` (int, text, map, bytes) → connection's answer. A server's answer from its parts, its body as bytes.
- `csv_rows[text]` (text) → rows of text, can fail with 'io'. CSV text as rows, each a map from its column's name to its text.
- `frame_of_csv[text]`, `frame_of_csv_bytes[bytes]`, `frame_of_json[text]`, `frame_of_parquet[bytes]`, `frame_of_rowbinary[bytes]`, `frame_of_postgres[bytes]` (text) → frame, can fail with 'frame'; (bytes) → frame, can fail with 'frame'. A table as a frame, from CSV text (or a CSV file's bytes read where they are, which `load` uses: no copy of the text), JSON records, Parquet bytes, ClickHouse's `RowBinaryWithNamesAndTypes`, or the messages Postgres answers a query with (its row description, rows, completion and ready-for-query).
- `frame_csv[frame]`, `frame_json[frame]`, `frame_parquet[frame]` (frame) → text, can fail with 'frame'; (frame) → text; (frame) → bytes, can fail with 'frame'. A frame as CSV text, as JSON records, or as Parquet bytes.
- `tensor_of_frame[frame]` (frame) → tensor, can fail with 'load'. A frame's cells as a matrix, a row each.
- `base64[bytes]` (bytes) → text. The bytes as base64, the standard alphabet padded with `=` (HTTP's Basic authorization, SMTP's AUTH PLAIN).
- `base64url[bytes]` (bytes) → text. The bytes as base64 in the URL-safe alphabet, unpadded, as a token's parts are written.
- `unbase64[text]` (text) → bytes, can fail with 'parse'. Base64's bytes, either alphabet, padded or not.
- `same[a, b]` (bytes, bytes) → bool. Whether two byte strings are equal, decided in time that does not depend on where they differ (a signature checked against the one computed).
- `pack[n, width, little = false]` (int, int) → bytes. An int as `width` bytes, big-endian, or little-endian with `little`.
- `unpack[bytes, at, width, little = false, signed = true]` (bytes, int, int) → int. The int the `width` bytes at `at` spell (little-endian with `little`; unsigned with `signed` false, where 8 bytes past 2^63 are refused), big-endian two's complement.
- `ieee[x, width = 8, little = false]` (number) → bytes. A number as the 8 bytes of its IEEE 754 double, big-endian.
- `terms[text]` (text) → list of text. The words of a text — each run of letters and digits, Unicode's, lowercased.
- `float_bytes[floats, width, little]`, `float_values[bytes, at, n, width, little]` (list of numbers, int, bool) → bytes; (bytes, int, int, int, bool) → list of numbers. A list of floats as their bits one after another, 8 bytes each or 4 of single precision, little-endian where `little` is true, and `n` floats read back from the bytes at `at`.
- `ieee[bytes, at, width, little]` (bytes, int, int, bool) → number. The float the `width` bytes at `at` spell.
- `binary[bytes, media]` (bytes, text) → response. A response of the bytes, as the media type names them (`msgpack`'s).
- `mask[bytes, key]` (bytes, bytes) → bytes. The bytes XORed with the 4-byte key, cycling.
- `read_head[stream, deadline]` A connection's answer's head read to its blank line.
- `upgrade[url, timeout]` A connection to a `ws://` or `wss://` URL's host upgraded to a WebSocket as RFC 6455 says.
- `socket_of[stream, url, unread]`, `stream_of[socket]` (stream, text, bytes) → socket; (socket) → stream. A socket over a stream — one the handshake upgraded, or a process's (`start`).
- `leftover[socket]`, `unread[socket, bytes]` (socket) → bytes; (socket, bytes) → nothing. The bytes a socket holds unread, taken.
- `mailer_field[mailer, name]` (mailer, text) → text. What a mailer holds: its `host`, `port` (as text), `user` or `pass`.
- `secure[stream, host]` (stream, text) → stream, can fail with 'sys'. A plain connection put behind TLS from here on (SMTP's STARTTLS), the certificate checked against the host's name.
- `civil[t]` A moment's civil date and time, UTC, as a list.
- `betainc[x, a, b]` (number, number, number) → number. The regularized incomplete beta function I_x(a, b).
- `gammainc[a, x]` (number, number) → number. The lower regularized incomplete gamma function P(a, x).
- `lgamma[x]` (number) → number. The natural log of the gamma function.
- `note[stream, key, text]`, `noted[stream, key]` (stream, text, text) → nothing; (stream, text) → text. A note kept on a connection under a key, read back (empty when there is none; empty text lets the key go).
- `machine[]`, `process[]`, `alive[pid]` () → text; () → int; (int) → bool. This machine's name (letters, digits, dots and dashes, or `local`), this process's number, and whether a process of this machine is running (a number that is none counts as running).
- `xor[a, b]` (bytes, bytes) → bytes. The bytes XORed one with the other, of one length (a SCRAM proof).
- `copy_of_frame[frame]` (frame) → bytes. The frame's rows in Postgres's COPY text format.
- `rowbinary_of_frame[frame, types]` (frame, list of text) → bytes, can fail with 'frame'. A frame as ClickHouse's RowBinary, each column encoded as the table's type for it names (one per frame column, in the frame's order).
- `shaped[t, dims]` (tensor, list of ints) → tensor. The tensor's values in the shape the list of sizes names.
- `remote[path]` Whether a path names a remote source.
- `exchange_on[stream, hostline, method, path, lines, body, deadline, keep]` One request on a connection already open, written in Crow.
- `exchange[url, method, lines, body, timeout]` One HTTP exchange, written in Crow.
- `redirected[from, location]` Where a redirect sends the request.
- `redirected_lines[lines, from, to]` The header lines a redirect takes along.
- `with_query[url, pairs]` The URL with the pairs added, each name and value URL-encoded, after the `?` it has or one it is given.
- `fetch[path, headers, query, timeout]` (text, map, map, number) → connection's answer, can fail with 'sys'. A remote source's answer, written in Crow.
- `put[path, bytes]` The bytes written to an S3 object, signed.
- `format_of[path]` A table's format by its path's extension (a URL's query left out).
- `format_sniffed[media, bytes]` The format of what a URL with no extension answered.
- `filesize[path]` (text) → int, can fail with 'sys'. How many bytes a file holds, from its metadata, the file unread.
- `file[path, from, n]` (text, int, int) → bytes, can fail with 'sys'. The `n` bytes at `from` of a file, read without the rest (a footer, one chunk).
- `modified[path]` (text) → moment, can fail with 'sys'. When the file was last written, a moment.
- `flushed[path]` (text) → text, can fail with 'sys'. The file, or the directory, written through to the disk (`F_FULLFSYNC` on macOS, `fsync` elsewhere), answering the path.
- `link[from, to]` (text, text) → text, can fail with 'sys'. A hard link, refused with the system's reason where `to` exists (a name claimed once).
- `move[from, to]` (text, text) → text, can fail with 'sys'. Renamed over `to`, atomically, as a manifest is replaced.
- `cell_kind[column]` (frame's column) → text. `int`, `float`, `text`, `bool`, `moment` or `vector`.
- `ints_of[column, from, to]` (frame's column, int, int) → list of ints. An int column's values of rows `from` to `to` (excluded), or a moment column's milliseconds.
- `floats_of[column, from, to]`, `bools_of[column, from, to]` (frame's column, int, int) → list of numbers; (frame's column, int, int) → list of bools. A float column's values (a vector column's rows laid flat), a bool column's.
- `millis_of[column, from, to]`, `zones_of[column, from, to]` (frame's column, int, int) → list of ints. A moment column's milliseconds and its offsets in minutes.
- `vectors_of[column, from, to]`, `vector_width[column]` (frame's column, int, int) → list of numbers; (frame's column) → int. A vector column's rows laid flat, and how many numbers each holds.
- `text_bytes_of[column, from, to]`, `text_ends_of[column, from, to]` (frame's column, int, int) → bytes; (frame's column, int, int) → list of ints. A text column's cells' UTF-8 one after another (a missing cell empty), and where each cell ends in it.
- `present_of[column, from, to]`, `missing_in[column, from, to]` (frame's column, int, int) → bytes; (frame's column, int, int) → int. Which cells are present as a bitmap's bytes (bit i of byte i / 8 for cell `from + i`; no bytes where every cell is), and how many are missing.
- `ints_column[ints, present]`, `floats_column[floats, present]`, `bools_column[bits, n, present]`, `moments_column[millis, zones, present]`, `vectors_column[width, floats, present]`, `text_column[bytes, ends, present]`, `text_dict_column[bytes, ends, codes, present]` (list of ints, bytes) → frame's column; (list of numbers, bytes) → frame's column; (bytes, int, bytes) → frame's column; (list of ints, list of ints, bytes) → frame's column; (int, list of numbers, bytes) → frame's column; (bytes, list of ints, bytes) → frame's column; (bytes, list of ints, list of ints, bytes) → frame's column. A column from its parts, `present` the bitmap `present_of` answers or no bytes for every cell.

## Also

- `apply[…]` (value, JSON value) → text, can fail with 'call'.
- `describe[…]` (value) → JSON value, can fail with 'describe'.

Generated by `crow test --docs --write` from the compiler's tables and the language specification. Edit those, not this page.
