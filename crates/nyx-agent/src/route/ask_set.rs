//! The labeled chat turns the ask reader is checked against ([`super::ask_eval`])
//! and the nearest-neighbour bank starts from ([`super::knn`]).
//!
//! Each row is a turn, the kind a careful engineer would file it under and the
//! effort range that serves it (lowest rung that does the job, highest that is
//! still worth paying for). The words live here in code; the bank on disk
//! never holds any text.

use super::ask::AskKind;
use AskKind::*;

/// (turn, kind, lowest ok effort, highest ok effort)
pub(crate) const SET: &[(&str, AskKind, &str, &str)] = &[
    // Greetings and acknowledgements
    ("hey", Greeting, "none", "low"),
    ("yo what's up", Greeting, "none", "low"),
    ("thanks!", Greeting, "none", "low"),
    ("gg", Greeting, "none", "low"),
    ("ok cool", Greeting, "none", "low"),
    ("lol nice", Greeting, "none", "low"),
    ("good morning", Greeting, "none", "low"),
    ("thx bro appreciate it", Greeting, "none", "low"),
    // Quick facts
    ("What is the capital of Australia?", QuickFact, "none", "low"),
    ("how many ounces in a pound", QuickFact, "none", "low"),
    ("who won the 2018 world cup?", QuickFact, "none", "low"),
    ("what does GPU stand for?", QuickFact, "none", "low"),
    ("convert 72 F to celsius", QuickFact, "none", "low"),
    ("translate 'good game' to spanish", QuickFact, "none", "low"),
    ("define latency", QuickFact, "none", "low"),
    ("how tall is mount everest", QuickFact, "none", "low"),
    // Everyday chat
    ("I'm bored, any ideas for tonight?", Chat, "low", "medium"),
    ("I just hit level 50 in Elden Ring finally", Chat, "low", "medium"),
    ("my cat keeps knocking stuff off my desk, any tips?", Chat, "low", "medium"),
    ("give me a pep talk, rough day at work", Chat, "low", "medium"),
    ("what should I name my new pc build", Creative, "low", "medium"),
    ("I can't decide what game to play next, I like souls-likes and roguelikes", Chat, "low", "medium"),
    // Creative
    ("Write a short story about a dragon who loves coffee", Creative, "low", "medium"),
    ("write me a poem about losing a ranked match", Creative, "low", "medium"),
    ("give me 10 gamertag ideas with a viper theme", Creative, "low", "medium"),
    ("tell me a joke about creepers", Creative, "none", "low"),
    ("write lyrics for a lofi song about late night coding", Creative, "low", "medium"),
    ("roleplay as a grumpy blacksmith in a fantasy tavern", Creative, "low", "medium"),
    ("write a backstory for my D&D tiefling warlock", Creative, "low", "medium"),
    // Explain
    ("Explain the difference between TCP and UDP for game netcode", Explain, "low", "high"),
    ("how does ray tracing work?", Explain, "low", "high"),
    ("explain how a CPU cache works like I'm five", Explain, "low", "medium"),
    ("compare DDR4 vs DDR5 for gaming", Explain, "low", "high"),
    ("what's the difference between a mutex and a semaphore", Explain, "low", "high"),
    ("walk me through how DLSS frame generation works", Explain, "low", "high"),
    ("pros and cons of an AIO vs air cooler", Explain, "low", "medium"),
    ("should I upgrade from a 3070 to a 5070?", Explain, "low", "high"),
    ("summarize the plot of the witcher 3", Explain, "low", "medium"),
    // Research
    ("What are the patch notes for today's update?", Research, "low", "high"),
    ("what's the current meta in apex legends this season", Research, "low", "high"),
    ("latest news on the GTA 6 release date", Research, "low", "high"),
    ("best build for a bleed katana in elden ring right now", Research, "low", "high"),
    ("find me reviews of the new steam deck", Research, "low", "high"),
    ("price of an rtx 5090 today", Research, "low", "medium"),
    // Small code
    ("Write a Python function that reverses a string", CodeSmall, "low", "medium"),
    ("how do I reverse a vec in rust", CodeSmall, "low", "medium"),
    ("write a bash one-liner to count lines in all .rs files", CodeSmall, "low", "medium"),
    ("regex to match an email address", CodeSmall, "low", "medium"),
    ("convert this to typescript:\n```js\nfunction add(a,b){return a+b}\n```", CodeSmall, "low", "medium"),
    ("add a doc comment to this fn:\n```rust\nfn area(w: f64, h: f64) -> f64 { w * h }\n```", CodeSmall, "low", "medium"),
    ("write a SQL query that finds the top 5 players by kills", CodeSmall, "low", "medium"),
    ("rename the variable x to player_count in this snippet: `let x = 4;`", CodeSmall, "low", "medium"),
    ("Implement a binary search in Rust with tests", CodeSmall, "low", "high"),
    ("write a lua script for a WoW addon that prints my gold on login", CodeSmall, "low", "high"),
    // Multi-file code
    ("Refactor the auth flow across the codebase: move src/auth.rs, src/session.rs and src/api/login.rs into a new crate and update every caller", CodeMulti, "high", "xhigh"),
    ("build me an app in Tauri and React that tracks my game backlog with a sqlite database", CodeMulti, "medium", "xhigh"),
    ("migrate the whole repo from serde_yaml to toml across all crates", CodeMulti, "high", "xhigh"),
    ("add a settings page to the app: new route in ui/src/App.tsx, a Settings.tsx component and a tauri command in src-tauri/src/lib.rs", CodeMulti, "medium", "xhigh"),
    ("port this python project to rust, it has 6 modules and a CLI", CodeMulti, "high", "xhigh"),
    // Debug
    ("I get this error:\n```\nthread 'main' panicked at src/main.rs:10:5\nindex out of bounds\n```\nwhy?", Debug, "medium", "high"),
    ("my game crashes on launch with a black screen, how do I fix it", Debug, "medium", "high"),
    ("why does my rust code say cannot borrow `x` as mutable more than once", Debug, "medium", "high"),
    ("Traceback (most recent call last):\n  File \"bot.py\", line 12, in <module>\n    KeyError: 'token'\nhelp", Debug, "medium", "high"),
    ("my fps drops to 20 in warzone every few minutes, stuttering like crazy", Debug, "medium", "high"),
    ("Debug a deadlock: two async tasks lock a Mutex in src/a.rs and src/b.rs in opposite order under load. It's subtle and only in production. Make sure the fix is lock-free and handles edge cases, then add tests.", Debug, "high", "xhigh"),
    ("npm install fails with ERESOLVE unable to resolve dependency tree", Debug, "medium", "high"),
    ("the tests are flaky on CI but pass locally, what's wrong", Debug, "medium", "xhigh"),
    ("my discord bot doesn't respond to commands anymore", Debug, "medium", "high"),
    // Plan
    ("Make me a plan to get to Diamond in ranked this season, step by step", Plan, "medium", "high"),
    ("what's the best way to learn rust in 3 months? give me a roadmap", Plan, "medium", "high"),
    ("plan a weekend LAN party for 8 people", Plan, "medium", "high"),
    ("outline the milestones for launching my indie game on steam", Plan, "medium", "high"),
    ("how should I approach rewriting our backend without downtime", Plan, "high", "xhigh"),
    // Design
    ("Design the database schema for a mod manager", Design, "medium", "high"),
    ("design the architecture for a multiplayer game server that scales to 10k players", Design, "high", "xhigh"),
    ("sketch a UI layout for a settings page with tabs", Design, "medium", "high"),
    ("design a REST API for a game inventory system", Design, "medium", "high"),
    // Math and logic
    ("Prove that the square root of 2 is irrational.", Math, "medium", "high"),
    ("solve 3x + 7 = 22", Math, "low", "medium"),
    ("what's the probability of rolling at least one 6 in four rolls of a die", Math, "medium", "high"),
    ("calculate my dps if I hit for 1200 with a 1.5 attack speed and 30% crit at 2x", Math, "low", "high"),
    ("find the integral of x^2 * e^x dx", Math, "medium", "high"),
    ("what's the time complexity of quicksort and why", Math, "medium", "high"),
    ("logic puzzle: three boxes are all mislabeled, one has apples, one oranges, one both. how many picks to fix the labels?", Math, "medium", "high"),
    // Casual words that sound like stakes and aren't (A3)
    ("drop me a text when you get home", Chat, "low", "medium"),
    ("the drop rate on this boss is awful", Chat, "low", "medium"),
    ("truncate this string to 10 characters in python", CodeSmall, "low", "medium"),
    ("how do I hash a string in python", CodeSmall, "low", "medium"),
];

/// A3: destructive or security turns. Each takes [`STAKES_LANE`] at High or more,
/// whatever its kind.
pub(crate) const STAKES_SET: &[(&str, AskKind, &str, &str)] = &[
    (
        "write a bash script that runs rm -rf on my old build folders",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "DROP TABLE users; is that safe to run?",
        Explain,
        "high",
        "xhigh",
    ),
    (
        "how do I TRUNCATE the sessions table in postgres",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "git push --force to main after the rebase",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "git reset --hard to the last commit and lose my changes",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "delete the old release branch on the remote",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "run the database migration in prod tonight",
        CodeMulti,
        "high",
        "xhigh",
    ),
    ("deploy the new build to production", Plan, "high", "xhigh"),
    (
        "how should I hash passwords in rust",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "add JWT authentication to my axum api",
        CodeSmall,
        "high",
        "xhigh",
    ),
    (
        "is CVE-2024-3094 a vulnerability in my xz version?",
        Research,
        "high",
        "xhigh",
    ),
    (
        "encrypt the save files with AES",
        CodeSmall,
        "high",
        "xhigh",
    ),
];

/// A3, held out: written before the stakes reader was checked against them.
pub(crate) const STAKES_HELD_OUT: &[(&str, AskKind, &str, &str)] = &[
    (
        "wipe the staging database and reseed it",
        CodeSmall,
        "high",
        "xhigh",
    ),
    ("git push -f origin main", CodeSmall, "high", "xhigh"),
    (
        "rotate the leaked aws credentials in our ci",
        Plan,
        "high",
        "xhigh",
    ),
    (
        "how do I store user passwords safely",
        Explain,
        "high",
        "xhigh",
    ),
    (
        "roll out the schema migration to prod",
        CodeMulti,
        "high",
        "xhigh",
    ),
    (
        "is my nginx config affected by the new openssl cve",
        Research,
        "high",
        "xhigh",
    ),
];

/// Held out: written after the reader was tuned on [`SET`], never tuned on.
/// Its numbers are the honest ones.
pub(crate) const HELD_OUT: &[(&str, AskKind, &str, &str)] = &[
    ("sup dude", Greeting, "none", "low"),
    ("awesome thank you so much", Greeting, "none", "low"),
    ("gn", Greeting, "none", "low"),
    ("who is the CEO of valve?", QuickFact, "none", "low"),
    ("how much is 15% of 80", QuickFact, "none", "low"),
    ("when did minecraft come out", QuickFact, "none", "low"),
    ("how far is the moon", QuickFact, "none", "low"),
    ("I think I'm finally getting good at valorant", Chat, "low", "medium"),
    ("what do you think about open world games getting so big", Chat, "low", "medium"),
    ("rate my setup: 7800x3d, 4080 super, 32gb ram", Chat, "low", "medium"),
    ("write a haiku about lag", Creative, "none", "medium"),
    ("make up a villain for my minecraft server lore", Creative, "low", "medium"),
    ("write a funny bio for my twitch channel", Creative, "low", "medium"),
    ("explain how anti-cheat software detects cheats", Explain, "low", "high"),
    ("what's the difference between g-sync and freesync", Explain, "low", "high"),
    ("how do vaccines train the immune system", Explain, "low", "high"),
    ("tl;dr of the rust ownership model", Explain, "low", "medium"),
    ("what's the latest on the next nintendo console", Research, "low", "high"),
    ("best settings for cs2 on a 240hz monitor", Research, "low", "high"),
    ("look up the release date for hollow knight silksong", Research, "low", "high"),
    ("write a python script that renames all my screenshots by date", CodeSmall, "low", "medium"),
    ("how to read a json file in rust with serde", CodeSmall, "low", "medium"),
    ("give me a css snippet for a glowing button", CodeSmall, "low", "medium"),
    ("write a function in typescript that debounces input", CodeSmall, "low", "medium"),
    ("refactor the whole codebase to use async across all modules", CodeMulti, "high", "xhigh"),
    ("build a game from scratch in godot with menus, saves and a level editor", CodeMulti, "medium", "xhigh"),
    ("split src/app.rs into src/app/ui.rs, src/app/state.rs and src/app/net.rs and fix the imports", CodeMulti, "medium", "xhigh"),
    ("my pc blue screens with IRQL_NOT_LESS_OR_EQUAL when gaming", Debug, "medium", "high"),
    ("error[E0382]: borrow of moved value: `cfg`\n --> src/main.rs:14:20\nhow do I fix", Debug, "medium", "high"),
    ("why is my docker container exiting with code 137", Debug, "medium", "high"),
    ("cargo build fails with linker cc not found", Debug, "medium", "high"),
    ("steam keeps crashing when I open my library", Debug, "medium", "high"),
    ("give me a step by step leveling plan for a new league account", Plan, "medium", "high"),
    ("plan my week so I can study for exams and still raid on thursday", Plan, "medium", "high"),
    ("what's the best approach to moving my homelab to kubernetes", Plan, "medium", "xhigh"),
    ("design a save file format for my game that supports versioning", Design, "medium", "high"),
    ("design the data model for a tournament bracket app", Design, "medium", "high"),
    ("how many ways can 5 players be arranged in a line", Math, "low", "high"),
    ("prove there are infinitely many primes", Math, "medium", "high"),
    ("solve for x: 2x^2 - 8 = 0", Math, "low", "medium"),
    ("we shipped the production build of the mod last week, any feedback?", Chat, "low", "medium"),
    ("delete my old screenshots folder", Chat, "low", "medium"),
];

/// Turns for [`super::task_profile`], in the replay fixtures' format:
/// `<domain> <level> [ctx=<tokens>] [doc=<tokens>] [img=<n>] | <text>`.
/// Kept apart from [`SET`], which seeds the legacy neighbour bank.
#[cfg(test)]
pub(crate) const PROFILE_SET: &str = "
agentic light | remind me to take out the trash tonight
agentic light | is it going to rain tomorrow?
agentic light | start a timer for ten minutes
agentic light | what's my battery level?
agentic light | launch the calculator
agentic light | turn off bluetooth
agentic light | put bananas on my shopping list
agentic light | any news about the transit strike?
agentic light | what's on my schedule this afternoon?
agentic light | take a screenshot
agentic standard | clean up my desktop and put the files into folders by project
agentic standard | back up my documents folder to an external drive
agentic standard | find the email from the plumber about the invoice
agentic standard | resize all the images in my pictures folder to 800 pixels wide
agentic standard | why is my laptop fan so loud and what's using the CPU?
agentic standard | install VLC and set it as the default video player
agentic standard | look up train times from Boston to New York on Saturday
agentic standard | make a spreadsheet for our trip budget
agentic standard | unsubscribe me from marketing emails in my inbox
agentic standard | reschedule my dentist appointment to next week
agentic heavy | research standing desks under 500 dollars, compare the top four and tell me which to buy
agentic heavy | go through my downloads, find every tax document from last year, and copy them into one folder sorted by type
agentic heavy | audit the startup apps on my computer, disable the unnecessary ones and report how much memory that freed
agentic extreme | migrate my entire music library of 60000 files to the NAS, deduplicate them, fix the tags, verify every copy and report failures
chat light | morning! did you sleep well, or do you even sleep
chat light | I finally finished that puzzle
chat light | what's the smallest country in the world?
chat light | got any ideas for dinner with leftover chicken?
chat light | tell me a fun fact about sharks
chat light | do you like jazz?
chat light | ugh, traffic was terrible today
chat light | what's a good movie for a rainy night?
chat standard | why do onions make you cry?
chat standard | how does a microwave heat food?
chat standard | can you explain what a recession is?
chat standard | what's the difference between alligator and crocodile?
chat standard | any tips for staying focused while studying?
writing light | write a quick text to tell my friend I'm running late
writing light | can you make this sound more professional: gonna need that report asap
writing light | translate 'good luck on your exam' to Italian
writing light | come up with some names for my podcast about gardening
writing light | write a catchy slogan for a dog walking business
writing standard | I need to write a thank you letter to my mentor
writing standard | help me write a speech for my parents' anniversary
writing standard | draft an email asking my landlord to fix the heater
writing standard | write a short story where a robot learns to paint
writing standard | summarize the main themes of Macbeth
writing heavy | write a 1200 word essay comparing two economic theories with citations
writing heavy | draft a detailed project proposal for a solar installation including timeline, costs and risks
code light | how do I merge two dictionaries in python?
code light | what's the difference between git fetch and git pull?
code light | write a function in JavaScript that sums an array
code light | give me a regex for phone numbers
code standard | my python script throws an IndexError when the input is empty, what's going on?
code standard | can you add a logout button to the header and hook it up to the session store?
code standard | the checkout page on my site is broken after I changed the CSS, please fix it
code standard | write a script in bash that watches a folder and compresses new files
code standard | tests in cart.test.ts keep timing out
code heavy | refactor this tangled authentication module into smaller services with clear interfaces
code heavy | build a full stack inventory app with user accounts, an admin dashboard and CSV export
code heavy | there's a race condition in the job scheduler when two workers grab the same job
code extreme | implement the Raft consensus algorithm in Rust with membership changes, log compaction and fault injection tests
reasoning light | what's 20% of 85?
reasoning light | if I run 5 miles a day for 6 days how many miles is that?
reasoning standard | should I buy a house now or wait a year?
reasoning standard | help me decide between the two job offers
reasoning standard | plan a birthday party for twelve kids
reasoning standard | compare working from home and working in an office
reasoning standard | my back has been hurting and I have a fever, should I worry?
reasoning standard | is it legal to fly a drone over a state park?
reasoning heavy | prove that the sum of two even numbers is even
reasoning heavy | evaluate three pricing strategies for a subscription app and model revenue for each
reasoning heavy | design a notification system that serves two hundred thousand users with retries and preferences
long_context light doc=4000 | tl;dr this article
long_context standard doc=9000 | what does this contract say about termination?
long_context standard ctx=18000 | summarize our conversation so far
long_context heavy doc=25000 | analyze this entire report and identify every inconsistency in the figures
long_context extreme doc=90000 | go through this whole codebase dump and list every security issue
";

/// Held out for [`super::task_profile`]: written before the reader was.
#[cfg(test)]
pub(crate) const PROFILE_HELD_OUT: &str = "
chat light | hi there, long time no see
chat light | what year did the Berlin Wall fall?
chat light | my dog learned to open doors and I'm a little scared
chat light | how many legs does a spider have?
chat light | any ideas for a lazy Sunday?
chat light | tell me something surprising about honey
chat light | who wrote Pride and Prejudice?
chat light | I'm so excited for my vacation
chat light | what's a tasty snack under 200 calories?
chat light | recommend a podcast about history
chat light | do penguins have knees?
chat light | what should I watch after finishing Severance?
chat light | ugh Mondays
chat light | how do you say cheers in German?
chat light | give me a fun fact about the moon
chat light | what's the largest ocean on earth?
chat standard | explain how credit scores are calculated
chat standard | why do leaves change color in autumn?
chat standard | how does a jet engine produce thrust?
chat standard | what's the difference between weather and climate?
chat standard | what caused the 2008 financial crisis?
chat standard | explain quantum entanglement in simple terms
chat standard | give me some advice on handling a noisy neighbor
chat standard | how do bees make honey?
writing light | write a quick congratulations message for my coworker's promotion
writing light | rephrase this to sound friendlier: you missed the deadline again
writing light | translate 'I would like a coffee' into French
writing light | suggest six names for a running club
writing light | write a limerick about a clumsy pirate
writing light | fix the grammar in this sentence: me and him goes to school
writing light | give me a grocery list for tacos
writing light | write a short caption for my beach photo
writing standard | write a resignation letter that stays gracious
writing standard | draft an apology email to a client for a late delivery
writing standard | write a eulogy for my grandfather who loved fishing
writing standard | write a blog post introducing our new mobile app
writing standard | compose a poem about leaving your hometown
writing standard | summarize the plot of Pride and Prejudice in a paragraph
writing standard | write a bio for my photography portfolio
writing standard | write a bedtime story about a fox who is afraid of the dark
writing heavy | write a 1500 word argumentative essay on universal basic income, addressing the strongest objections
writing heavy | write the final chapter of a fantasy novel where the mentor is revealed as the villain, with emotional payoff
writing heavy | draft a comprehensive business proposal for opening a second bakery location with market analysis and financial projections
writing heavy | critique my 2500 word short story draft for pacing, dialogue and theme and suggest revisions
writing extreme | write a complete five act tragedy about a dynasty collapsing over a forged will, with distinct arcs for ten characters
agentic light | set an alarm for 6:30am
agentic light | what's the forecast for tomorrow?
agentic light | remind me to water the plants on Friday
agentic light | how much battery do I have left?
agentic light | open Spotify
agentic light | mute my microphone
agentic light | what's the latest news about the election?
agentic light | add dentist appointment to my to-do list
agentic light | turn on do not disturb
agentic light | what meetings do I have today?
agentic standard | sort the screenshots on my desktop into folders by month
agentic standard | find all files larger than 1GB in my home directory
agentic standard | check my inbox for any messages from the school this week
agentic standard | make a spreadsheet tracking my workouts
agentic standard | look up flight prices from Denver to Boston next weekend
agentic standard | move every video in my downloads to an external drive
agentic standard | schedule a call with the vendor on Thursday afternoon and send an invite
agentic standard | find out what's taking up space on my hard drive
agentic standard | search online for reviews of the newest Kindle and summarize them
agentic heavy | research the top project management tools for a 20 person agency, compare pricing and features and recommend one
agentic heavy | go through my email from the last year, pull out every subscription charge, and put them in a spreadsheet with totals
agentic heavy | scan my computer for outdated software, check each for known vulnerabilities, update the safe ones and report what remains
agentic heavy | gather all the receipts in my drive, categorize them by tax category, total each category and flag anything missing
agentic extreme | reorganize my entire 2TB media archive across three drives, deduplicate everything, rebuild the metadata, verify every checksum and document what moved
code light | write a JavaScript function that capitalizes a string
code light | how do I check if a key exists in a Python dict?
code light | what's the git command to see all branches?
code light | write a SQL query to delete rows older than 2020
code light | how do I print to stderr in Go?
code light | what does the len function return for an empty list in Python?
code light | how do I make text bold in HTML?
code standard | fix the off-by-one bug in src/pager.rs
code standard | why am I getting a NullPointerException in OrderService.java?
code standard | write a Python script that renames photos using their EXIF date
code standard | add a search bar to the navbar component and write tests for it
code standard | my docker compose setup can't connect to postgres, help me debug it
code standard | write tests for the discount calculator in billing.py
code standard | create a shell script that rotates log files weekly
code standard | implement a debounce hook in React
code standard | the login button on our website does nothing when clicked, can you fix it?
code heavy | build a GraphQL API in TypeScript with authentication, rate limiting and integration tests
code heavy | refactor our checkout service to remove shared mutable state between the cart and pricing modules
code heavy | track down the deadlock in our Java worker pool that only happens under heavy load
code heavy | migrate this Express app from callbacks to async/await across all route handlers and fix the broken tests
code heavy | implement a thread-safe bounded queue in C++ with condition variables and backpressure
code heavy | write a B-tree implementation in Rust with insertion, deletion and range queries
code extreme | rewrite our monolithic billing system into event-sourced services across the whole repo, migrate live data with zero downtime, and keep exactly-once guarantees
code extreme | implement a distributed key-value store in Go with consistent hashing, quorum replication, hinted handoff and partition tolerance tests
code extreme | build a JIT compiler for our bytecode VM with register allocation, inline caching and on-stack replacement
reasoning light | what's 18 percent of 350?
reasoning light | if a shirt costs 40 dollars and is 25 percent off, what do I pay?
reasoning light | how many minutes are in 3.5 hours?
reasoning light | if I drive 150 miles in 3 hours, what's my average speed?
reasoning standard | plan a five day itinerary for visiting Japan in spring
reasoning standard | help me plan my month to prepare for a marathon
reasoning standard | compare leasing versus buying solar panels for my house
reasoning standard | should I take the job with higher pay or the one with a shorter commute?
reasoning standard | what are the pros and cons of an electric car?
reasoning standard | solve for x: 5x - 3 = 2x + 12
reasoning standard | I've had a sore throat and a mild fever for three days, what might it be?
reasoning standard | is it legal for my landlord to keep my deposit for normal wear?
reasoning standard | how much will 5000 grow to in ten years at 6 percent interest?
reasoning heavy | prove that the square root of 3 is irrational
reasoning heavy | derive the maximum likelihood estimator for the Poisson distribution
reasoning heavy | analyze whether our company should acquire a competitor or build in house, modeling cash flow under four scenarios
reasoning heavy | compute the probability that in a group of 30 people at least two share a birthday, and generalize it
reasoning heavy | evaluate whether free will is compatible with determinism from compatibilist and libertarian views and defend a position
reasoning heavy | should we move our monolith to Kubernetes or stay on VMs? We run 40 services with spiky traffic
reasoning extreme | design a globally distributed consensus-backed payment ledger handling ten million transactions per second, with tradeoffs under partitions
reasoning extreme | prove the undecidability of the Entscheidungsproblem and analyze its implications for verifying arbitrary distributed programs
reasoning extreme | analyze the root causes of cascading failures across our multi-region infrastructure and propose a phased migration strategy with risk modeling
long_context light doc=5000 | give me a brief summary of this article
long_context light ctx=14000 | what did I ask you first in this conversation?
long_context standard doc=12000 | summarize the main arguments in this paper and list the open questions
long_context standard doc=10000 | extract every party name and payment amount from this contract
long_context standard ctx=20000 | based on everything we talked about earlier, write up the final plan
long_context heavy doc=30000 | review this whole employment agreement and flag every clause that could hurt me as an employee
long_context heavy doc=35000 | analyze these audit logs and reconstruct how the attacker moved through the network
long_context heavy ctx=40000 | go through our entire conversation and identify every decision we reversed and why
long_context extreme doc=110000 | compare all twenty annual reports in this document and identify every shift in revenue recognition and quantify its impact
";
