---
name: anti-hall-clear
description: Clear this session now, on request - handover first, then the engine clears the chat and resumes from it. Use for "clear session", "clear this session", "handover and clear", or "cancel the clear".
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

Run it only when the owner asked for it.
