# Privacy

Nyx Agent collects no telemetry and sends nothing to the maintainer. Error reports stay on your computer.

Your saved chats, memory, and keys are stored on your computer. Some features send data to other services, a few of them in the background and by default. This page lists the main ones. Type `/privacy` in a chat to see what is allowed and what was sent.

**Offline only** (Settings → Privacy & data) stops internet traffic. Devices on your own network stay reachable.

## AI models

- When a cloud model answers, it receives the prompt: your message, the chat so far, and the context the app adds.
- xAI (`grok.com`, `x.ai`, `api.x.ai`) receives chats and memory in model prompts by default.
- Other AI providers you add, and hub hand-offs, need your grant first.
- Background work such as Pulse posts and ideas can also use a model.

## Connectors and web calls

Text the agent writes into a connector call, a web search, a web address it opens, or a mod search is sent without a separate grant. That text can include notes from your memory. When it repeats a note the app recalled, the call is logged on your computer as memory (`egress.jsonl`). The log records the destination and the kind of data, never the content.

## Web search

- With xAI's hosted search, xAI runs the search.
- Otherwise the app runs it. By default it tries public sources in turn until one answers: DuckDuckGo, Brave, Startpage, Mojeek, Bing, the public SearXNG servers `searx.be` and `search.ononoki.org`, then Wikipedia. Each source it tries receives the search words.
- A SearXNG address or Brave API key you saved is tried before Wikipedia, or used alone when you pick it as your search source.

## Weather

Pulse Weather is on by default. Turn it off in Settings → Pulse → **Pulse Weather**. It needs no account and no model.

- It uses the place saved in Personal → Locations.
- With no saved place, it looks for a location line in your profile memory (`memory/USER.md`) and sends that line to Open-Meteo's geocoding service (`geocoding-api.open-meteo.com`).
- If that finds nothing, it asks `ipwho.is` once for an approximate location based on your IP address.
- The place it finds is saved. Open-Meteo (`api.open-meteo.com`) receives its coordinates for the forecast. For a place in the US, the National Weather Service (`api.weather.gov`) receives them for alerts.

## Pulse feeds

Pulse fetches public sources in the background. A fresh install follows a starter list of free feeds, and Pulse adds sources as your interests grow. Sources include RSS and Atom feeds, Hacker News, Reddit, GitHub releases, YouTube channels, and web searches for topics. A search sends the topic's words to the search service. When Pulse follows your Steam games, it asks Steam for their news. Post images come from the sites that host them.

## Other services

Features you turn on or use contact the services they need. Examples are downloading a local model from Hugging Face, checking for drivers, searching mod sites, and the accounts and connectors you add.

## On-device model

When Use Local AI on this computer is on (Settings → Local AI):

- The app picks the cheapest model that can do the work: this PC's model first, then a free cloud model, then a paid one.
- Most hard work and research go to a cloud model. Hard coding work can run on this PC when the hardware is strong enough. While a game or other work keeps the GPU busy, chats can go to the cloud.
- When this PC's model can't finish a task, the task can move to a cloud model.
- Offline, this PC's model takes what it can. Work that needs the cloud waits for the network.
- Sensitive data you haven't allowed to the cloud stays on this PC.
- The model loads only when it's needed and unloads when it sits idle.
- Explicit 18+ chats run only on this PC's model.

## Updates

- Every two hours Nyx Agent asks GitHub for this project's release list to see if a newer version is out. The request carries no account, chat or key.
- An update downloads when you click **Download** and installs when you click **Restart to update**. It installs only if its signature matches the project's key.
- An update downloaded while a 3D print is running waits, then installs by itself once the print is over. **Install now** installs it sooner.
- AppImage, Windows, and macOS installs keep a copy of the previous version when they can. If the new version stops within 90 seconds on two starts without a clean quit, the next start puts the previous one back. `.deb` installs have no rollback.
- Offline only skips the check entirely.
