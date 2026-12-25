# Opentelex visual design

Drawn from Mimestream and Apple Mail (solid selection, coloured mailbox icons, unread
dots in the margin), Notion Mail (large subject, coloured labels, attachment tiles,
reply box inside the thread) and Superhuman (content first, clear inbox splits).

- **Surfaces.** The sidebar is a neutral grey, the list and reader are white (light) or black
  (dark). Greys carry no tint. The reader has the most room and the least chrome.
- **Colour.** The accent is black, white in dark, for selection, unread and the primary action. A second
  set, `--hue-*`, belongs to mailboxes, categories, file types and avatars only. It always
  carries meaning, never decoration. Use `--hue-x` for icons and `--hue-x-bg` behind them.
- **Selection.** The open thread is a solid accent row with `--on-accent` text and an inset
  8px radius. Hover is a light tint of the same shape. No full-bleed rows.
- **Faces.** People are round avatars: 32px in lists, 36px in the reader. Accounts are 18px
  rounded squares, so the two never look alike.
- **Type.** Subject 22/28 semibold with -0.015em tracking. Message text 14.5/1.6, at most
  68 characters wide. Lists 13px, meta 12px. Names 600, subjects in lists 500, previews 400.
- **Space.** 24px around reader content, 32px from 1200px wide. Separate groups with space
  first, a hairline second, a box last.
- **Boxes.** Only for things you can pick up or act on: attachment tiles, the summary, the
  reply box, editors, menus. Radius 10px, 1px `--line`, no shadow unless it floats.
- **Labels.** 20px high, 6px radius, hue text on the hue background, 11.5px medium.
- **Buttons.** One primary per surface. Toolbar icons 30px, in groups of related actions.
- **Motion.** 120 to 180ms, ease-out, opacity and transform only. None for reduced motion.
