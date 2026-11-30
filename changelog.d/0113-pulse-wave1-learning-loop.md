# Pulse Wave 1 — close interest & feedback learning loop

- Wired `Act::Love`, `Act::Save`, `Act::Dislike`, and `Act::NotThis` on `pulse:writer:*` Feed cards into `interests::feedback_anchored`, `source_bias`, `queue_related`, and `follow_place`.
- Included single-word `InterestSource::KnowMe` tags in `searchable_interest()` (`search_topics()`).
- Wired multi-chat `observe_chat` + `promote_from_evidence` into non-scratch chats, added periodic memory/saved/PC tag re-sync with stale topic decay (`sync_from`, `sync_know_me`, `decay_stale`), and included `probe_queries` in Pulse research lookups.
- Added cooldown-gated, quiet-hours-safe `wake_debounced()` on explicit interest add/pin and Feed card Likes.
