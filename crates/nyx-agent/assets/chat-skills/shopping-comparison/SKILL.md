---
name: shopping-comparison
description: "Shopping Comparison: compare products by the user's budget, needs and dealbreakers, with sources for any price or spec. Use for 'which one should I buy'."
---

# Shopping Comparison

Needs web access for current prices, stock and reviews.

1. Ask for budget, must-haves and dealbreakers in one line. Skip what is given.
2. Search with the web search tool. If it is missing or fails, say you are offline and compare only what the user pasted or told you. Prices, stock and reviews change, so say they are unchecked. Never present a guess as fact.
3. Compare two to four options in a short table: price, the facts that matter, one downside each. Link the source for each price or spec.
4. Give a pick and the reason. Say how fresh each price is.
5. Do not assume reviews are honest. Prefer specs and independent sources.

Rails: compare and report only. Never add to a cart, buy, sign up, or message a seller unless the user clearly asks in this turn.
