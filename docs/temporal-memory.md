# Chat memory, Pulse, and follow-ups

Chat always offers these tools with their full schemas. The `grokhub-self` MCP server exposes the same tools.

| Tool | Use |
| --- | --- |
| `remember` | Save a fact, preference, goal, or temporary event when the user asks. |
| `forget` | Delete a memory by id or text, together with every claim derived from it. |
| `recall_memory` | Search saved memories and read their time bounds and source messages. |
| `pulse_read` | Read visible Pulse items without changing their read status. |
| `follow_up` | Create, list, complete, or cancel a local reminder. |

Scratch chats cannot use these tools. Read-only chats can use `recall_memory` and `pulse_read`. Turning off memory writes prevents new memories from being saved; the user can still forget existing ones.

## Storage

Memories live in `memory/temporal.sqlite` in the app's configuration directory. Secrets are rejected, and personal data is sealed with the same vault used by the agent memory repo.

Each version records two timelines. `valid_from` and `valid_to` say when the claim is true. `recorded_at` and `recorded_to` say when the store held that version. `aspect_type` is `fact`, `preference`, `event`, or `goal`. `source_message_ids_json` lists the source messages, usually as `chat:<thread>#<turn>`.

A new value for the same single-valued topic ends the previous value and keeps it in history. Temporary events keep their own start and end times and do not replace lasting facts unless the user explicitly asks to replace one. Background reflection extracts memories from user messages, and consolidation combines related memories with compatible time bounds while preserving those bounds and source links.

Forgetting deletes every version of the selected claim, all derived claims, and related follow-ups and local drafts. It also removes matching entries from the older memory stores. Hashed records prevent background reflection from saving the forgotten claim again. The user can explicitly ask to remember it again.

Personal's **Wipe everything** also deletes all temporal memories, their versions, derived claims, and local drafts, along with follow-ups linked to those memories. Earlier chat turns are not learned again by background reflection or by Personal's **Reflect**.

## Personal cards and slash commands

Reflection saves each Personal card it learns as a temporal memory too, under the topic `user:<slot>`. A memory belongs to a card when it has that topic or the same text.

- Forgetting or pausing a card hides its memory, and any summary that quotes it, from chat context, `recall_memory`, `/recall`, and export. Undo or resuming the card brings it back.
- Editing a card replaces its memory with the new wording.
- `/recall` and the search on the Memory page include current memories, labeled `chat memory`. Personal's export lists them under **Saved from chat**.
- `/forget <topic>` deletes memories that mention the topic, together with the memories of the cards it forgets. Its preview lists them first.
- When the user forgets a card that Reflect learned, later Reflect runs skip the chat turn that card came from.

`remember` saves nothing when the current user message says "don't remember this". Older file-based memories use identifiers derived from their content, so deleting one entry does not change the identifiers of the others.

## Background preparation

Due follow-ups appear in later chats. Background preparation stores private local drafts for upcoming follow-ups, events, and goals. These drafts are available through `follow_up` with the `list` action. Background preparation never sends messages or changes Pulse items, and proactive and automated runs cannot use these tools to change memory or follow-ups.
