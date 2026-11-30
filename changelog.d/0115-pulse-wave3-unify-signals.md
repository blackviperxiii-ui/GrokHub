# Pulse Wave 3 — unify fragmented taste & signal stores

- Added 30-day recency decay (`DECAY_HALF_LIFE_MS`, `weights_at`, `preferences_at`) to `card_taste::Taste` so recent reactions outweigh stale ones.
- Introduced `card_taste::PulseSignals` (`from_stores`, `load`, `search_topics`, `writer_line`) unifying `interests.json`, `card-taste.json`, `pulse-sources.json`, and `reactions.json` into one coherent signal path while keeping `Dismiss` strictly zero-penalty.
- Wired `PulseSignals` into live feed ranking (`pulse::build` via `rank_live_with_signals`) and query generation/writer steering (`pulse_feed::write_post`) so topic weights, mutes, source bias, and taste weights drive both search queries and card ranking.
