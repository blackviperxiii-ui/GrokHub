# Pulse Wave 2 — deeper research, comment extraction & synthesis

- Added time-bounded `fresh_requests()` (`hn.algolia.com/api/v1/search_by_date`) query synthesis from top interests, taste notes, and active games.
- Added fallback non-`<p>` article text extraction in `page_context()` (stripping `<script>`, `<style>`, `<nav>`, `<header>`, and `<footer>`) so JS/div-heavy layouts yield full content.
- Extracted top HN and Reddit comments (`extract_hn_comments`, `extract_reddit_comments`) into `Research` text, raised `PAGE_READS` to `4`, expanded `PAGE_TEXT_CHARS` (`4500`), `RESEARCH_TEXT_CHARS` (`5500`), and `SNIPPET_CHARS` (`1200`), and validated `grounded_details` against unclipped `full_text`.
- Raised Feed synthesis effort to `"medium"` and stopped burning unseen/uncited picks in `pulse-sources.json` when `parse_written` fails with `UNREADABLE`, `NO_SOURCE`, or `REPEAT`.
