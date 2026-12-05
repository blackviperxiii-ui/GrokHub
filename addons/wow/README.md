# Nyx Agent addon for World of Warcraft

Nyx Agent ships this addon inside the app and keeps it installed for you. When it finds a Battle.net WoW install (Windows, macOS, or Linux under Proton / Wine), it copies this folder into each flavor's `Interface/AddOns/NyxAgent` and quietly replaces an older app-owned copy. Type `/reload` in game after an update (restart WoW the first time so it loads). **Remove addon** deletes only that folder; opening the WoW page again puts it back.

## Which versions

One copy loads on Retail and every Classic flavor: Mists of Pandaria Classic, TBC Classic Anniversary, Classic Era, WoW Forever, Titan Reforged, and their PTR and beta clients. The `## Interface:` line lists each live build number, so no flavor marks it out of date.

Retail gets the most data. Classic has no Mythic+, Great Vault, renown, specializations or mount journal on most flavors, so the addon reads what Classic does have: professions from the skill list, your talent trees in place of a spec (for example `Arcane (40/21/0)`), reputations, currencies, quests and everything else below that the flavor offers. Anything a flavor lacks is left out.

## What it does

It listens to Blizzard's public addon events and writes a `NyxAgentDB` saved variable with your own characters' level, class, spec, zone, gold, item level (equipped and overall) and gear, professions, currencies, renown and reputations, Mythic+ rating and keystone, Great Vault progress, raid and dungeon lockouts, achievement points, mounts and pets, quests, played time, boss kills and wipes, deaths and achievements. Nyx Agent reads `WTF/Account/<account>/SavedVariables/NyxAgent.lua` (and older `Loadout.lua` copies) and never runs them.

It reads nothing in combat, when Midnight hides many values, and nothing at logout, when the game has already cleared values such as gold. It sends no chat or addon messages (its notes print only in your own chat window), makes no protected calls and automates nothing.

In game it says hello in chat when you log in, and on Retail shows up in the minimap's addon menu. Click it there, or type `/nyxagent` (or `/loadout`), for a one-line summary.

## Combat log reminder

The Nyx Agent app follows finished Mythic+ keys and boss pulls through the combat log file WoW writes after you type `/combatlog`. When you enter a dungeon, a raid or a Mythic+ key with combat logging off, the addon says so once in your chat window. It only asks the game whether logging is on and never turns it on for you. Type `/nyxagent logreminder` to turn the reminder off, and again to turn it back on.

WoW finds new addons only when it starts, so quit and restart WoW after the first install. WoW writes saved variables only on logout, exit or `/reload`, so new data shows up in Nyx Agent after one of those.

## Install by hand

Copy the `NyxAgent` folder into `World of Warcraft/_retail_/Interface/AddOns/` (or `_classic_`, `_anniversary_`, `_classic_era_`, and the PTR or beta folders). On Linux under Wine that folder is inside the prefix's `drive_c`.

Nyx Agent writes the `## Interface:` line from the game's own `.build.info` when it installs, so the addon isn't marked out of date. When copying by hand, tick **Load out of date AddOns** if WoW flags it.
