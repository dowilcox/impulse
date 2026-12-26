---
description: UI/UX craft, tactile interaction, and visual polish standards for Impulse (impulse-app)
---

# Impulse UI/UX Polish Standards

Treat Impulse as a craft-focused native desktop IDE: don't settle for "technically works" when an interaction feels rough, ambiguous, or unfinished. Optimize for how every control looks, responds, and feels under real use.

## 1. Tactile, Direct Manipulation
- **Manipulate the real thing:** Dragged, resized, or moved UI elements should feel physically lifted and responsive—for example, drag previews should look like the actual card, row, or tab being moved (dimming the original slot in place) rather than showing a generic text-only popup pill.
- **Unambiguous, forgiving targets:** Provide clear spatial feedback for where an action will land (such as directional insertion indicators on drop targets, crisp hover/focus rings, and full-card or list-tail hit zones) rather than requiring pixel-hunting narrow strips.
- **Smooth motion & cursor cues:** Use accurate cursors (`pointer`, `grab`, resize arrows), avoid jarring layout jumps during hover or drag, and respect the user's Reduce Motion preference.

## 2. Honest Affordances & State Consistency
- **What you see is what it does:** Every visible chevron, badge, pill, or toggle must reflect and control real visible state—never show an expanded disclosure while hiding its contents behind a separate flag, and never leave dead or invisible-no-op actions enabled in menus.
- **Consistency across parallel surfaces:** Keep interactions and visual treatments consistent across sibling drawers, panels, and item kinds (e.g., `Scratch` alongside folder workspaces, Workspaces alongside Activity Scope, chevrons aligned with context-menu actions).
- **Respect user intent:** Logical actions (keyboard shortcuts, context-menu moves, filters) and session persistence must match the rendered visual hierarchy and preserve user choices (order, collapse state, layout) across restarts.

## 3. Layout Craft & Real-World Data
- **Design for messy real inputs:** Long file paths, branch names, and terminal titles must shrink and elide cleanly (`flex_1().min_w_0()` with middle/end ellipsis) without hard-clipping or crowding out trailing badges, diff counts, or action buttons.
- **Clean alignment & restraint:** Follow Impulse's tonal layering, `1px` hairlines, spacing rhythm, and typography in `DESIGN.md`. Align nested rows and icons cleanly, and avoid duplicating the same item in two places (e.g., skipping agent terminals from generic tab rows when already shown as rich agent rows).

## 4. Responsive Live Feedback Without Idle Overhead
- **Live when interacting, cheap at rest:** Ensure interactive states stay live even inside cached chrome/panes (`parts::kept()` bypasses `.cached()` while a drag is active, and chrome observers track everything visibly rendered), while constructing transient UI (drag previews, context menus, tooltips) lazily on demand so idle frames stay fast.

## 5. Verify Feel, Not Just Tests
- Unit tests and `cargo fmt` prove logic, not feel. For UI/UX work, verify interactions end-to-end in the `dev-app` build (`cargo build --profile dev-app -p impulse-app`)—checking hover, click, drag, truncation, collapse/expand, and persistence with realistic workspaces.
