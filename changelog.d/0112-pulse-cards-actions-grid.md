# Pulse card actions, clean Dismiss, and dense responsive grid

- Moved `Not interested`, `Snooze`, `Save`, `Ignore for now`, and `Remind me later` into the `⋯` corner menu so primary card action rows stay compact (2–3 buttons per card type) and wrap cleanly without horizontal scrolling.
- Added a visible `Dismiss` (`×`) button on every Pulse card (Feed and For You ideas) that removes the card cleanly with zero taste, interest, or proactive ranking penalty.
- Updated Pulse Feed and For You grids to fill wide screens cleanly (`auto-fill`, `grid-auto-flow: dense`, `.has-media` spanning 2 columns on wide screens) and added a `layout-sweep` overflow guard for Pulse card action rows.
