# The chat view (T76 slice 1)

Code: `rust/crates/orca-workbench/src/chat/`.

## Sources

| What                                 | From                                                                            |
| ------------------------------------ | ------------------------------------------------------------------------------- |
| Items (finished and still streaming) | `claudeChat.history`, then `claudeChat.subscribe {afterSequence: headSequence}` |
| Full ask input                       | live `claudeChat.subscribe` (`chat.ready.openAsks`, `ask` events)               |
| Ended, journal write error           | live events                                                                     |

The view does not read live text deltas. orcad writes streamed text to the journal every 75 ms,
so the item stream already carries it. There is one source for the transcript.

## Join

- An item is identified by `itemId`. A higher `revision` replaces a lower one; anything else is dropped.
- Items are ordered by `sequence` (creation).
- A new item older than the oldest loaded one is dropped while older pages remain. Paging fetches it.
- The item stream starts at the first page's `headSequence`: no gap. A repeat is dropped by revision.
- After a reconnect the view loads the newest page again and merges it.
- The stream starts at that first `headSequence` again, so an old item gets its new revision.
- If the newest page starts after the newest loaded `sequence`, the view starts again from that page.

## Lazy start

A new chat has no process. The first send runs `claudeChat.start` (with `resume` for a stored chat
that is not running), then `claudeChat.send`.

If the connection is lost during `claudeChat.send`, the text stays in the composer. The view says that
the message may have arrived and asks to check the chat.

## Connection states

| State                                                                      | Shown                                                          | Action                          |
| -------------------------------------------------------------------------- | -------------------------------------------------------------- | ------------------------------- |
| Connecting                                                                 | "Loading chat…"                                                | none                            |
| New                                                                        | "Message Claude to start" and earlier chats of the workspace   | open one                        |
| Idle or running                                                            | transcript and composer                                        | Send, Stop                      |
| `claude_missing`, `claude_too_old`, `claude_signed_out`, other start error | one fixed text                                                 | Try again                       |
| orcad gone                                                                 | "Lost the connection to orcad."                                | retried every second; Reconnect |
| `chat.gap`                                                                 | nothing: items come from the journal; open asks are read again | none                            |
| `journalWriteFailed`                                                       | "Chat history could not be saved."                             | none                            |
| `ended`                                                                    | "Claude stopped." (with the error)                             | the next send resumes           |

## Asks

- The card comes from the journal item (title, outcome) and the live event (full input).
- Allow is off until the full input is in the card.
- Only a click, or Enter or Space pressed (not held, no modifier) on a focused button, answers.
  Nothing focuses a button by itself.

## Permission mode

The view never shows less access than the running CLI has.

- A send applies the shown mode first. If orcad refuses, the message does not leave.
- A view that finds a running CLI applies its shown mode. If orcad refuses, the view closes the CLI. The next message resumes it.
- A refused choice restores the mode that holds. An unanswered choice stays shown and is applied again on reconnect.
- An answer to an older choice is ignored while a newer one is unanswered.
- Full access takes a second confirmation.

## Closing a tab

Closing a chat tab stops the chat, as today's app does. Removing a workspace does the same.

- A busy chat asks first: it works, waits for an answer, or has a message on its way.
- The terminal setting that turns off the running-process prompt also turns off this one.
- A chat that another open tab shows keeps running.
- A normal app quit does not stop chats.
- A closed chat stays in "Earlier chats" and resumes.
- The view's driver outlives the tab until orcad has the close. It retries while orcad is unreachable.
- If the app quits before orcad has the close, the chat keeps running.
