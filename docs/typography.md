# Typography in Rocky: current state and the path to text shaping

This document records what Rocky's text pipeline does (0.4.4), what it does
not do, and how shaping is integrated without breaking the cell grid. 0.4.1
evaluated the options and added no dependency; 0.4.2 adopted rustybuzz once
two concrete features needed a shaper (emoji sequences and ligatures); 0.4.3
uses it for complex scripts as well; 0.4.4 adds grapheme cluster mode (DEC
2027), bidirectional display and Arabic joining.

## Current pipeline

1. `alacritty_terminal` parses the output and stores one character per cell,
   plus zero-width characters (combining marks, variation selectors) attached
   to the cell. Wide characters occupy a cell and a spacer cell; widths come
   from `unicode-width`, and Rocky now uses the same crate for its own text
   (tab titles, IME preedit), so both always agree.
   **Grapheme cluster mode** (0.4.4, `src/terminal/graphemes.rs`): Rocky's
   parser handler wraps the engine. While a program has set DEC mode 2027,
   every code point that continues the current extended grapheme cluster
   (UAX #29 via `unicode-segmentation`, including GB9c conjuncts) is attached
   to the cluster's first cell instead of taking cells, and the cluster is as
   wide as its first code point, two cells with a spacing mark or VS16 after
   an emoji, and two for emoji from U+1F000: Neovim's rules, verified against
   its output. All other sequences pass through unchanged (the delegation is
   generated from vte 0.15's `Handler` trait, so none falls back to a
   default).
2. Every frame, `screen::snapshot` copies the visible cells. Damage tracking
   hashes each row (character, zero-width marks, colours, flags, selection,
   hyperlink, placeholder) and only rows whose hash changed are redrawn.
3. Each cell's base character is rasterised by `TextRenderer` (`fontdue`),
   from the configured face (real bold/italic faces when present, synthetic
   otherwise), configured fallbacks, then automatic fontconfig fallback loaded
   on a background thread. Box drawing, blocks, shades, braille and powerline
   are drawn procedurally so they join across cells.
4. **Colour emoji** (new in 0.4.1): fonts whose glyphs are PNG bitmaps
   (CBDT/CBLC or sbix tables, e.g. Noto Color Emoji) are read with
   `ttf-parser` (already used by fontdue), decoded with the `image` crate
   Rocky already uses for backgrounds, scaled with a triangle filter to the
   character's cells (two for wide characters) and alpha-blended. Characters
   with default emoji presentation (double-width characters in the symbol and
   emoji blocks) prefer a colour font over outline fonts that fontconfig
   ranks earlier (Font Awesome, DejaVu Sans on the development machine).
5. **Emoji sequences** (new in 0.4.2, `src/renderer/clusters.rs`): ZWJ
   sequences, skin-tone modifiers, regional-indicator pairs (flags), tag
   sequences (subdivision flags), keycaps and VS16 are collected from the
   cells they occupy and shaped with rustybuzz against the colour font; when
   the font's GSUB tables turn the sequence into one glyph, that glyph is
   drawn at the first cell and the other cells of the sequence draw nothing.
   Cell widths are those of the VT engine (`wcwidth` per character), which
   is what programs used to place the text after the sequence.
6. **Ligatures** (new in 0.4.2, optional, `typography.ligatures`): see
   "Integration" below.
7. **Complex scripts** (new in 0.4.3, always on, `clusters::complex_runs`):
   runs of cells in an Indic script (Devanagari to Sinhala), Tibetan, Myanmar
   or Khmer, with the zero-width characters attached to each cell, are
   shaped with rustybuzz using the font that draws their first character
   (the same choice `build_glyph` makes: face, configured fallbacks, then
   automatic fallback). Glyph clusters are mapped back to the cells of their
   characters; each cluster is positioned with the shaper's advances and
   offsets (vertical too, for marks), centred in its cells and drawn from its
   first cell. Runs whose shaping matches plain per-cell drawing are left to
   the normal path.
8. **Bidirectional display** (0.4.4, `src/terminal/bidi.rs`,
   `typography.bidi`): after the snapshot, rows of the primary screen that
   contain right-to-left characters are reordered for display with
   `unicode-bidi` (UAX #9, left-to-right paragraphs). The snapshot's cells
   are put in visual order with their visual columns, mirrored brackets are
   swapped in right-to-left runs, and the cursor gets its visual column; the
   grid, selections and mouse reports stay logical (the mouse maps a visual
   column back with the same function). The alternate screen and rows with
   image placeholders are never reordered. **Arabic runs**
   (`clusters::rtl_runs`) are then shaped right to left with the font that
   covers them, in logical order, and each cluster is drawn on its leftmost
   visual cell, so letters join and lam-alef becomes one glyph over its two
   cells.
9. A glyph that spans several cells (ligature or cluster) is drawn piece by
   piece, each piece clipped to one cell and in that cell's colours, so the
   block cursor, the selection and colour changes stay visible inside it.
10. Invisible format characters (variation selectors, ZWJ/ZWNJ, word joiners,
   tags) are never drawn, even when they are attached to a cell.
11. Glyphs are clipped to their own row, so a partial redraw of one row is
   pixel-identical to a full redraw (`partial_redraws_match_full_redraws`).

### Known limits

- Ligatures are opt-in and limited to runs within one row and one style; no
  kerning (a monospaced grid has none).
- Bidi applies to the primary screen only, with left-to-right paragraphs
  (implicit mode, like VTE's default): full-screen programs position every
  cell themselves and are left alone; a line starting with Hebrew still
  starts at the left margin. There is no control sequence for applications
  to switch bidi modes. Syriac, Thaana and NKo rows are reordered, but only
  Arabic-script runs are shaped into joined forms.
- Without mode 2027, Indic clusters keep the widths the VT engine gives
  their characters (`wcwidth`: a conjunct's second consonant and spacing
  vowel signs take columns), which is what the shell and Vim count. Neovim
  counts graphemes instead and enables mode 2027, which gives it its widths.
  A conjunct in one cell (`स्ते` for Neovim) is drawn in that cell, narrower
  than its natural width.
- Outside the complex-script runs, combining marks are drawn over their base
  cell with the font's default mark offsets, without GPOS mark positioning
  (fine for Latin, Vietnamese, Thai and Hebrew points as tested).
- Without mode 2027, `❤️` (VS16 on a narrow character) is drawn as a colour
  emoji inside its single cell (small) and sequences keep the widths of
  their parts (👩‍💻 uses four cells); with it, each is one two-cell
  character.
- COLR/CPAL vector colour fonts (e.g. Twemoji COLRv1) are not rendered in
  colour; only bitmap colour fonts are. COLRv0 (layers of outline glyphs in
  palette colours) would fit the current rasteriser, but the only COLR font
  installed on the development machine is a musical-notation font, so it
  could not be validated against real emoji; COLRv1 also needs gradients and
  transforms, i.e. a vector painter.

## Options evaluated for shaping

| Option | What it is | Fit for Rocky |
|---|---|---|
| rustybuzz | Pure-Rust port of HarfBuzz's shaper, built on `ttf-parser` (already in the tree) | Smallest step: no C dependency, same font parser as fontdue. Shaping only; rasterisation stays in fontdue. |
| HarfRust | HarfBuzz project's newer pure-Rust shaper built on the fontations crates (`read-fonts`) | Likely the long-term successor; brings a second font-parsing stack next to ttf-parser. Check maturity and API stability when adopting. |
| HarfBuzz (C) via bindings | The reference shaper, installed on every Arch system (`harfbuzz` package) | Most complete and fastest, but adds unsafe FFI, a build-time `pkg-config` dependency and a runtime library dependency in the PKGBUILD. |
| swash | Shaping, scaling and colour glyph rendering in one crate | Would replace fontdue entirely; larger change than needed. |
| cosmic-text | Full text layout (lines, bidi, editing) on top of a shaper and swash | Designed for proportional UI text; its layout model fights a fixed grid. Not a fit. |

Versions are not pinned here on purpose: verify the current releases and
their dependency trees (`cargo tree`) at adoption time.

Decision (0.4.2): **rustybuzz 0.20.1**. It shares `ttf-parser` 0.25 with
fontdue, needs no C library, and adds four small pure-Rust Unicode data
crates. HarfRust remains the candidate to move to once it is the maintained
successor and Rocky can drop a font parser in exchange.

## How shaping is integrated without breaking the grid

Implemented in 0.4.2 as described below, with these differences from the
original plan: runs also stop at spaces (shorter runs, better cache hits; no
monospace ligature crosses a space). Since 0.4.3 a multi-cell glyph is drawn
clipped per cell in each cell's colour.

The grid stays the source of truth: the cursor, selection, mouse reporting,
search, hyperlinks and image placeholders all keep working in cell
coordinates. Shaping only changes how a row's pixels are produced.

1. **Run segmentation.** Split each row into runs of consecutive cells with
   the same face (regular/bold/italic), the same resolved font and no
   procedural glyphs (box drawing keeps its own path). Colours do not split
   runs for shaping, only for painting.
2. **Shape the run** with features from the configuration (`liga`, `calt`,
   off by default for ambiguous fonts). The shaper returns glyphs with
   cluster indices pointing back into the run's text.
3. **Snap to cells.** Each cluster covers exactly the cells of its source
   characters; its glyphs are positioned at the cluster's first cell and the
   advances are replaced by `cells × cell_width`. A ligature such as `=>`
   therefore spans two cells and can never shift later columns.
4. **Paint per cell.** A cluster spanning several cells is drawn once,
   clipped to the row; foreground colours are applied per cell by clipping
   the cluster's bitmap to each cell's columns, so a ligature over a colour
   boundary still shows both colours.
5. **Cursor and selection.** When the cursor or a selection edge falls
   inside a multi-cell cluster, that cluster is drawn unshaped (as most
   ligature-capable terminals do), so the cursor never sits in the middle of
   a glyph.
6. **Caching.** Shaped runs are cached by the row hash that damage tracking
   already computes; a row that did not change is neither reshaped nor
   redrawn. This keeps the cost proportional to the damage.
7. **TUIs.** Box drawing, powerline and braille are excluded from shaping,
   and ligatures can be limited to runs without background changes, so
   full-screen applications that rely on exact alignment are unaffected.

## Conditions that were required before adding the dependency

All of these hold in 0.4.2:

- A concrete feature needs it (ligatures requested by users, or a complex
  script that has to be readable), not "for completeness".
- The steps above are implemented behind a configuration switch with
  shaping off by default, so the current behaviour stays available.
- `rocky debug render-bench` shows the shaped path within budget: on the
  development machine a full 213x63 frame costs about 3 ms today, partial
  frames about 0.5 ms; shaping must not push typical partial frames past a
  millisecond.
- The pixel-equality test between partial and full redraws is extended to
  shaped rows and passes.

Measured (`rocky debug render-bench --font JetBrainsMonoNerdFontMono-Regular.ttf
--ligatures`, 1920x1080): full frames ~3.3 ms instead of ~2.9 ms without
ligatures, partial frames ~0.45 ms instead of ~0.43 ms, and partial frames
remain pixel-identical to full ones. With ligatures off nothing is shaped.
