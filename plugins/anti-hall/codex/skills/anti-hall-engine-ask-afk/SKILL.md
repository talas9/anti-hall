---
name: anti-hall-engine-ask-afk
description: "Use when asking the owner a question, being asked to consult the advisor, or running in AFK mode and a question, advisor or AFK guard applies."
---

# Questions, advisor and AFK

Questions to the owner, the advisor requirement and AFK mode.

## Guards

- `ask-guard`: Advises on or blocks a question put to the user, and notes background agents still in flight
- `advisor-guard`: Require advisor consultation where configured
- `afk-mode`: UserPromptSubmit, PreToolUse, PostToolUse, Stop (Claude) / SessionStart, UserPromptSubmit,...

## Switches

- `afk.answerPresence` = true: The afk.answerPresence setting: an answered question-tool call (PostToolUse of...
- `afk.conciseCodex` = true: The afk.conciseCodex setting: on Codex (no output styles), inject the concise reply rule...
- `afk.enabled` = true: The afk.enabled setting (master switch): off turns the whole AFK feature off (no idle detection,...
- `afk.enforce` = true: The afk.enforce setting: while AFK, nudge once and then hold (at most afk.max_blocks times) a...
- `afk.idleDetect` = true: The afk.idleDetect setting: enter AFK by itself after afk.idleMinutes without an owner prompt on...
- `afk.idleMinutes` = 20: The afk.idleMinutes setting: minutes without an owner prompt (any session on this machine) after...
- `afk.measure` = true: The afk.measure setting: count each main-session turn's output tokens from the transcript usage...
- `afk.noQuestions` = true: The afk.noQuestions setting: while AFK, deny the harness question tool (afk.question_tools)...
- `afk.noStop` = true: The afk.noStop setting: capture the owner's plain-word no-stop orders per session and hold a...
- `afk.presentMinutes` = 10: The afk.presentMinutes setting: minutes an owner prompt lifts its session's question block
- `afk.promptCommands` = true: The afk.promptCommands setting: a prompt that is exactly one of afk.words_on / afk.words_off /...
- `guards.denyChildQuestions` = true: Refuse child workspace questions
- `guards.noBlockingQuestions` = "off": Question mode: off, advise or block
- `guards.questionAgentsNote` = true: Where the in-flight agents note switch is read from (guards.questionAgentsNote, default on)
- `guards.denyPrimaryQuestions` = true: Refuse Primary questions
- `guards.advisorPlan` = true: Blocks a plan written with no advisor call once
- `guards.advisorRank` = false: Skips plan/retry blocks for an equal/higher main
- `guards.advisorRetry` = true: Blocks a re-edit after a failed run with no advisor call once
- `guards.advisorReview` = true: Blocks a non-flagship review agent once
- `guards.advisorSayDo` = true: Blocks a Stop once per turn that promises an advisor call
- `guards.advisorThinking` = true: Nudges, then blocks once, thinking dispatch by a non-flagship main
- `afk.offerHold` = true: Hold a turn that ends offering work

_Generated from the engine registry by `ah-engine docs --format skill`; do not edit by hand._
