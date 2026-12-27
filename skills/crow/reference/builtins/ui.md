# ui: every builtin's signature

After `use ui`. Views and the element vocabulary, reactive state and inputs, the layout vocabulary, charts, and styling.

## Reactive Data and Inputs (`use ui`)

- `fetch[url]` A frame loaded once by HTTP GET when the page connects.
- `poll[url, seconds]` The same, re-fetched every `seconds`, one at least, whatever other sources the page polls.
- `field[label, var, type = '', lines = 0]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. A labeled input two-way bound to reactive variable `var` (inside a view).
- `slider[label, var, min = 0, max = 100, step = 1]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. A range input bound to a number.
- `checkbox[label, var]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. A checkbox bound to a bool.
- `toggle[label, var]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. A switch bound to a bool.
- `radio[options, var]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. One of several strings, as radio buttons.
- `tabs[options, var]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. One of several strings, as a tab strip.
- `select[options, var]` options `id = ''`, `class = ''`, `tip = ''`, `change = handler`. One of several strings, as a dropdown list.
- `progress[value, max = 1.0]` A progress bar.
- `icon[name, size = 'm', color = '']` An icon from the closed set (below), sized by the type scale, colored by a token.

## Layout — the vocabulary

- `stack[a, b, ...]` children top to bottom, each the container's full content width.
- `row[a, b, ...]` children left to right on one line.
- `grid[a, b, ..., columns = 2]` cells left-to-right, top-to-bottom, equal columns.
- `overlay[base, top]` `top` positioned over `base` by `anchor = 'center' | 'top_right' | ...`.
- `scroll[child, height = '360px']` a fixed-height viewport; the platform scrolls.
- `gap`, `pad` (`'m'` or `'m l'`), `margin` the spacing scale `xs s m l xl` = 4 8 16 24 32 px.
- `align` `start center end stretch` (cross axis).
- `justify` `start center end between around` (main axis).
- `width`, `height`, `min_width`, `max_width` `'240px'`, `'50%'` (width only), `'fill'` for remaining space.
- `size`, `weight`, `font` the type scale `xs s m l xl xxl` = 12 14 16 20 24 32 px.
- `surface = 'card'`, `radius`, `border = true`, `shadow` surfaces: radius `none s m l round`, shadow `s m l`.
- `color`, `background` a colour token: `text muted accent up down surface bg`.
- `lines = 2` clamp a wrapping paragraph.
- `below = 'phone' | 'tablet'`, `becomes = 'stack'`, `columns_then = 1`, `hidden_below` responsive rules at named widths (phone < 600, tablet < 1024).
- `open = true`, `side = 'left' | 'right'` a disclosure's or layer's state (any bool expression) and a drawer's or dropdown's side.
- `tip = 'text'`, `fit = 'cover' | 'contain'`, `active = '/path'` a tooltip on anything; how an `img` fills its `aspect` box.

## Revealing and framing

- `details[summary[...], ..., open = true]` A disclosure: the summary always shows, the rest only when open.
- `dropdown[summary[...], panel, side = 'right']` A button that opens a floating panel.
- `modal[child, open = var]` A dialog layer over a dimmed page while `open` is true.
- `drawer[..., open = var, side = 'left']` A side panel layer, sliding from the right by default.
- `toast[..., open = var]` A brief notice at the bottom corner while `open` is true.
- `divider[]` A rule between siblings: horizontal in a `stack`, vertical in a `row`.
- `nav[a[...], ..., active = path]` A navigation row; the link whose `href` equals `active` gets `aria-current="page"` and the stylesheet's active look.
- `header[...]` The app's bar: a surface with a border holding its name, its `nav` and a status chip, laid out as a row (`gap`, `justify`, `align` as on any row).
- `widget[name, props = value, on = map[event = handler]]` A piece of the page the program's own JavaScript draws.

## Charts — `chart[frame, ...]`

- `x` Column of moments for the x axis. Default `'ts'`.
- `candles` Four column names — open, high, low, close. Default `[]`.
- `lines` Column names drawn as line series. Default `[]`.
- `bars_y` Column drawn as a volume pane under the chart. Default `''`.
- `marker` A moment marked with a vertical play-head. Default `0`.
- `tz` Timezone for the axis ticks. Default `'UTC'`.
- `height` Height in pixels. Default `320`.
- `panes` Lists of column names, each list drawn as its own strip under the volume with its own scale. Default `[]`.
- `levels` Reference lines keyed by column, drawn dashed in the pane that holds the column. Default `0`.
- `points` A frame of markers on the main pane. Default `0`.
- `seek` A handler: every bucket becomes a click target and the handler receives the bucket's moment. Default `0`.

## Also

- `a`, `button`, `code`, `div`, `footer`, `form`, `h1`, `h2`, `h3`, `h4`, `h5`, `h6`, `img`, `input`, `label`, `li`, `meta`, `ol`, `option`, `p`, `pre`, `section`, `span`, `summary`, `table`, `tbody`, `td`, `textarea`, `th`, `thead`, `title`, `tr`, `ul`

Generated by `crow test --docs --write` from the compiler's tables and the language specification. Edit those, not this page.
