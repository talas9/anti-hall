---
name: anti-hall-clear
description: Clear this session now, asked by the owner or by the agent itself - handover first, then the engine clears the chat and resumes from it. Use for "clear session", "clear this session", "handover and clear", or "cancel the clear".
---

# Clear on demand

The same sequence as at the context point, started now. Run the verb and follow its answer:

```
"$HOME/.anti-hall/ah-engine/bin/ah-engine" handovers clear
```

- It names the next step: usually write the handover (the `anti-hall-handover` skill) at the given path, run the `handovers done` command, then end your turn.
- If your saved handover is complete and nothing followed it, it says so: just end your turn.
- Where the engine cannot clear the session it gives the line to tell the owner.
- To take the request back: `... handovers clear --cancel`.

The owner may ask for it, and so may you: at a clean break (a task finished, the next one unrelated) with work left to do, when the context no longer helps. Not in the middle of a task, and not while the owner waits for your answer. Only the session itself asks; a subagent never runs it (it would clear its parent).
