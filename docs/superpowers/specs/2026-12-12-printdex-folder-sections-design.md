# Folder sections in the library overview — design

Status: draft for Max's approval (2026-12-12). Size: a small change, short design.

## Why

Max: the overview "displays all the models from every folder loosely". Today the grid
(and list) at **All** is one flat run of every model, sorted by name or recently added.
Picking a folder in the sidebar narrows it, but the result is still one flat run of
everything below that folder. The folder structure exists in the app (sidebar tree,
folder line on cards) but never shows in the grid itself.

Goal: the overview reads as organised by the user's own folders, while staying one
scrollable page where every matching model can still be seen.

## Decisions (Max, 2026-12-11/12, decision cards)

- **Group into folder sections**, not explorer-style browsing and not a general
  Group-by control.
- **Sections sit one level below where you are.** At All, one section per top-level
  folder; with the sidebar on `Miniatures`, the sections are `Miniatures`' sub-folders.
  The sidebar tree stays the way to go deeper.
- **Full sections, all models shown** (not folded previews with "Show all"). Results
  come sorted by section; the grid and list draw collapsible headings.

## Approaches considered

1. **Full sections (picked).** Engine orders results by section, then by the current
   sort; the app draws headings. Smallest change. Very big libraries still hit the
   existing 5,000-result cap; because results are ordered by section, the cap drops
   whole trailing sections (status bar already says when results are capped).
2. **Section previews.** Each section shows two rows and "Show all (N)", loaded on
   demand. Scales to huge NAS libraries but starts folded and is roughly twice the work.
   Not picked.

## Behaviour (my calls unless marked, Max can correct)

- **Section key**: the first path segment of the model's `rel_path` below the current
  scope (the scope root is the library root for All/Library, the folder for
  `Scope::Folder`). A folder model's own folder counts as its path.
- **Loose models**: models directly in the scope root (no deeper folder) form one
  section, shown **first**, headed with the library or folder name (e.g. "In Miniatures").
- **Several libraries at All**: sections are each library's top-level folders, ordered by
  library then folder name; the heading shows the library name small before the folder.
  With one library, no library prefix.
- **Section order**: folder name, case-insensitive, natural order (`Part 2` before
  `Part 10`). **Within a section** the current sort applies (name, recently added, or
  relevance for a text search).
- **Heading**: folder name, model count, a fold chevron. Clicking the name opens that
  folder as the scope (same as the sidebar tree); clicking the chevron folds/unfolds.
  Fold state lasts for the session, keyed by library + path (not saved to settings).
- **Search and filters** keep the sections; sections with no matches are hidden.
- **Collections** with their own order (`SortOrder::Collection`) stay flat. Tag and
  smart-filter scopes are grouped like All.
- **Switch**: the sort menu gets "Group by folder", on by default, saved in
  settings.toml. Off = today's flat view.
- **List mode** shows the same headings as full-width group rows.
- **Keyboard**: arrow keys move across sections as if headings weren't there (Down from
  a section's last row goes to the next section's first row); folded sections are skipped.
- **Empty state** unchanged; a scope with one section still shows its heading.

## Constraints

- Grid stays virtualized: headings become rows of their own height in the row layout
  (`crate::grid` gets a section-aware layout: a list of heading/model rows with offsets),
  so only visible rows build widgets. Must stay smooth at 100k models.
- Ordering happens in the SQL query, so the 5,000 cap cuts at the end of the result,
  never leaving gaps inside earlier sections.
- No new dependencies, no `unsafe`. Layout follows DESIGN.md (20px gutter, headings 8px
  above content, 24px after the previous group). Strings go through i18n.
- Screenshots of the result go on the PR (dark + light, grid + list, multi-library).

## Non-goals

- Explorer-style folder tiles, nested sub-sections, grouping by material/tag.
- Folded "Show all" previews or per-section lazy loading.
- Changing how models are grouped from files (3MF/STL grouping stays as is).

## Left to the builder

- Exact SQL for the section key (prefix strip + first segment) and natural sort.
- Heading visual details within the Frosted print language (check with DESIGN.md).
- How selection/scroll position is kept when toggling grouping or folding.
