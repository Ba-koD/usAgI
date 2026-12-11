# Settings UI rules

## ScrollView
- Don't put a custom component directly inside a ScrollView and assume it measures content height.
- Instead use a direct builtin VerticalLayout child and set content-height to max(visible-height, rows.preferred-height).
- Because an unmeasured custom child can leave content-height at zero and hide reachable rows.
- Don't place search fields inside the scrolling content of a provider picker.
- Instead pin search above the ScrollView and scroll only the result rows.
- Because the query must remain usable while the last provider is visible.
- Don't let Fluent's overlay scrollbar cover tags, checks, or delete buttons.
- Instead reserve a 14px right gutter in scrollable rows and clamp content-y after row deletion.
- Because the scrollbar overlays content rather than changing its measured width.

## PopupWindow
- Don't resize a popup, expand a Fold, or add unbounded rows after show().
- Instead use constant-height view swaps, fixed-height slots, or bounded scroll lists.
- Because PopupWindow freezes its height when opened.
- Don't leave popup-only editing or search state stale after outside-click dismissal.
- Instead keep it inside PopupWindow or reset it on every open and close.
- Because outside-click closes the popup without a parent-level dismissal callback.
- Don't wrap UiButton in a preferred-size Rectangle for button-anchored popups.
- Instead inherit UiButton directly and preserve 34×34 compact buttons and a 6px popup gap.
- Because wrapper measurement shifts the anchor and clips the popup.

## Assets and verification
- Don't hand-approximate official brand SVGs or gradients.
- Instead use Simple Icons or @lobehub/icons-static-svg assets; tint monochrome icons with Theme.ink and leave multicolor art transparent.
- Because brand colors and silhouette must remain faithful across themes.
- Don't use a static screenshot as proof that a row can be reached or clicked.
- Instead verify content-height > visible-height, scroll to bottom, click the final row, and check the dispatched account action.
- Because layout can look correct while wheel, scrollbar, or row dispatch is broken.
- Don't judge popup geometry before opening it.
- Instead inspect built-app PNGs at 1000×700 and 640×700 with top and bottom popup states after show().
- Because popup height and layout settle only when opened.
