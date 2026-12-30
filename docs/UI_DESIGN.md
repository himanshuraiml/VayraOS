# How VayraOS looks and feels

Calm, soft and clear, in the way of macOS, with the colours of VayraOS. The content is what counts;
frames, lines and buttons stay in the background until they are needed.

## Rules

1. **Depth instead of lines.** Surfaces differ by a slightly other tone and soft shadows. No bright
   outlines around windows, buttons or cards; at most a hairline (`theme.line`).
2. **Icons before words.** Common actions in a toolbar are icon buttons without a frame, with a name that
   shows when the mouse rests on them. Words only for the one main action, or if no icon is clear.
3. **One main action.** At most one filled accent button in a view.
4. **Everything answers.** What can be clicked changes when the mouse is over it and when it is pressed.
   What cannot be used now is dimmed, not hidden, unless it never applies.
5. **Nothing is empty.** A view without content says what belongs there and offers the next step:
   large quiet icon, short title, one sentence, one button.
6. **Honest.** Hardware that is missing or has no driver is shown as "Not available". Never a switch
   that does nothing.
7. **Quiet.** Motion is short (up to 180 ms), and nothing is redrawn while nothing happens: the
   processor must sleep.
8. **Both themes.** All four themes are readable: text on its ground at least 4.5:1, muted text 3:1.
9. **Small and large.** Windows of 280 x 220 and the phone layout stay usable: things wrap, shrink or
   move into a "more" menu.

## Measures

Spacing in steps of 4: 4, 8, 12, 16, 24. Corners: windows 12, panels 18, cards 12, buttons and fields 8,
chips and switches fully round. Rows in lists 32, in forms 44. Toolbars 46 with buttons of 32 x 32.
Icons 18 in toolbars, 16 in lists, 20 in the bar at the top. Text `Ui` for all, `Strong` for names and
headings in cards, `Small` for captions and second lines, `Title` for the heading of a page, `Huge` for
one large number or time.

## The toolkit

Apps use these and draw no buttons of their own:

- `ui.icon_button(r, icon, name, enabled, on) -> bool`: no frame; soft ground under the mouse, accent when `on`.
- `ui.tools(area, &[Tool]) -> Option<usize>`: a toolbar; takes its height from `area`. `Tool::Icon { icon, name,
  enabled, on }`, `Tool::Text { label, enabled }`, `Tool::Main { label, enabled }`, `Tool::Line` between groups, `Tool::Space`
  pushes the rest to the right. What does not fit goes into a "more" menu at the end.
- `ui.segmented(r, &[&str], now) -> Option<usize>`: one of a few views.
- `ui.search(r, field, hint) -> bool`: round field with a magnifier.
- `ui.empty(area, icon, title, text, action: Option<&str>) -> bool`: a view without content.
- `ui.row(r, selected) `: ground of a row in a list, with hover and selection.
- `ui.menu(at, &[MenuItem]) `: a menu that opens at a place, closes by Escape or a click elsewhere, and works by keyboard.
- `ui.slider(...)`, `ui.toggle(...)`: also used by `form.rs`.
- `ui.button`, `ui.main_button`, `ui.tabs`, `ui.field`, `ui.dialog`, `ui.ask`: as before, in the new look.
- `ui.is_over(r) -> bool`: whether the mouse is there; registers `r`, so that the window is drawn again only
  when the mouse goes from one such place to another.
