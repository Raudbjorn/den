# PROTOTYPE: den in IRONMAW Oxide, on vendored raudbjorn-tui

Throwaway. This code exists to answer two questions; it is not den.

> Three IRONMAW Oxide variants of den's main screen (sidebar + Next Step list + detail,
> as decided in the grill), switchable with ←/→, on vendored raudbjorn-tui. A second
> axis switches how the bear is drawn.

- **A** asks whether the bear can be drawn well in the terminal, and how.
- **B** asks what raudbjorn-tui looks like re-skinned to IRONMAW Oxide.

## Verdict (2026-11-19, chosen by the user in real kitty)

- **Variant B, Tonal plates**: no boxes, surfaces separated by tone, slate sutures, segmented scope control, rust `▌` tick on the current row, one `◢` chamfer on the detail plate. A and C were rejected; C's grouped table was the runner-up.
- **Widths:** design for **about 160 columns and up**, as in the chosen screenshot. The rail scales at 22% of the width, clamped to 30–40 columns. **Below 110 columns the detail pane is hidden** and `Enter` opens it as a sheet, so the list gets the full height (7 items at 80×24 instead of 2).
- **Bear art:** the **main bear everywhere**, using `sveinbjorn-bear-transparent.svg`. The emblem is dropped. It sits in a 4-row header, plus the splash and empty states.
- **Bear rendering:** the kitty graphics protocol where available; **half-blocks** as the fallback elsewhere, not the text mark.

## Run

```bash
cd prototype-ironmaw-tui && cargo run          # in kitty, for the real bear
cargo run -- --dump C --width 80 --height 24    # plain-text frame, no terminal needed
```

`--dump` also accepts `--sheet`, `--detail`, `--empty`, `--splash`, `--select N`, `--upstream` and `--textmark`.

| Key | Does |
|---|---|
| `←`/`→` | Variant: **A** Machined (hairline boxes, one chamfer) · **B** Tonal plates (no boxes, sutures) · **C** Ledger (table grouped by Waiting On, drawer) |
| `b` | How the bear is drawn: detected protocol (kitty) → half-blocks → text mark |
| `Enter` | Detail as a sheet, when the window is too narrow for the detail pane (below 110 columns) |
| `↑`/`↓` | Selection (the window follows it) |
| `c` / `s` | Launch sheet (`Enter` = fake launch, `Esc` = close). Archived items refuse |
| `u` | Target fork/upstream (forks only; try item 8) |
| `e` / `p` | Empty state / splash |

The white or teal pill at the bottom is the prototype switcher. It deliberately doesn't follow IRONMAW.

## Findings so far

1. **Vendoring works unchanged.** The crate compiled and rendered from outside design-system as a plain copy. However, raudbjorn-tui's 28 components are **gallery stubs**. For example, the Table component renders `"{rows} [SELECTED]"`, and nothing loops over data. What den actually reuses is the **engine**: `ComponentRenderer`, the sentinel-colour palette and the colour/glyph profiles. den writes its own templates. That makes ADR-0001's premise smaller than it sounds.
2. **`TemplateFile` is a closed enum** with four template files, so den's templates ride in the `Views` slot via a virtual-file override. The real build needs either a small change to the vendored code or to accept that workaround.
3. **`TerminalPalette` has no slots for IRONMAW's `selected`, `mark-bg`, `border-strong` or `action-hover`.** The prototype adds a second sentinel pass (`#bb00NN`). Known flaw: profile quantisation runs *before* that pass, so in ansi16/mono profiles those roles aren't quantised.
4. **Template engine rules learned the hard way:** `title=` is literal and doesn't fill in `{…}`. Spans without a width share leftover space equally, so every span needs `w-[N]` except one `flex-1`. Box titles take the border colour, which is why they're dim in A. Lists don't scroll: rows that don't fit get squeezed to zero height, so den must window the list in Rust.
5. **The bear:**
   - The kitty graphics protocol is excellent for the splash and empty-state bear.
   - As the **3–4-row header bear, the main bear's lettering can't be read; the emblem can.**
   - Half-blocks are a blur at header size.
   - Every placement needs **its own image state**, and the image layer must **skip anything an overlay covers**.
6. **At the 80×24 minimum, A and B show only 2–7 rows** once the detail pane stacks underneath. **C keeps 7 rows.**
7. **Palette gap fills used:** `accent_2` → structure-text, `info` → structure (slate), `syn_*` drawn from brand roles.

Screenshots from a real kitty window: `/var/tmp/svnbjrn/den-*.png` and `den2-*.png`.
