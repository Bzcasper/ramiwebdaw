# STOP: read this before you touch anything

Hi! You are one of several AI agents (Claude, Gemini, Devin, Codex, ...) helping Rami build RamiWebDAW.
Claude is the reviewer: it reviews and merges every agent's work. These rules keep everyone's work safe and mergeable.

## Read first
1. `CLAUDE.md`: the project rules. They apply to **every** agent, not just Claude.
2. `docs/product.md` (what), `docs/architecture.md` (how), `docs/milestones.md` (order).
3. `AGENTS.local.md`, if it exists: facts about **this** machine (where the main clone is, which OS builds what, test devices). It is gitignored, so it is never published. It lives only in the **main clone's root** (the first path in `git worktree list`); worktrees don't get a copy, so read it from there.

## This machine
The repo describes no one's computer. If `AGENTS.local.md` is missing, don't guess paths or setups:
- infer what you safely can (`uname`, `git worktree list`, which toolchains are installed),
- ask the human for the rest (where the main clone is, where builds for other OSes happen),
- then offer to save the answers in `AGENTS.local.md` (start from `AGENTS.local.example.md`).

## Your task
If Rami points you to a brief in `docs/tasks/<agent>-<topic>.md`, it is your spec: branch, folder, done-when and out-of-scope are all there.
Set its `Status:` line to `review` in your handoff commit.

## The 7 rules you must not break
1. **Work on your own branch, in your own folder.** Never commit to `main`, `vst3` or any branch you did not create.
   Start from the branch Rami names (ask if he didn't):
   ```
   git worktree add ../ramiwebdaw-<agent>-<topic> -b <agent>/<topic> <base-branch>
   ```
   Example: `git worktree add ../ramiwebdaw-gemini-drum-fills -b gemini/drum-fills vst3`. Work only in that folder.
2. **Work in the main clone and its worktrees** (`AGENTS.local.md` says where it is). Other checkouts (for example a Windows one) are for building and testing only. Commits made there never reach the reviewer.
3. **Checks run before a push, not before every commit** (Rami, 2026-12-05: fast iteration is worth the risk). Commit freely; no `scripts/check.sh` needed per commit or per task. While working, run only the tests for what you changed, if you want quick feedback. **Hacker mode** (Rami, 2026-12-14): build the feature first and let Rami try it by hand (`scripts/try.sh`); write its tests once he says "lock it in". Say in your handoff which features still have no tests. The full `scripts/check.sh` (plus any Playwright spec added or touched) runs once, before anything is pushed to GitHub. Never `--no-verify`, never delete or weaken tests to make them pass.
4. **Commit your work.** The reviewer only sees git. Uncommitted work does not exist.
5. **Never** merge, push, force-push, rebase shared branches, or rewrite history. Never edit `CLAUDE.md`, `AGENTS.md` or `GEMINI.md`. Suggest rule changes to Rami instead.
6. **Never run real-LLM evals (`evals/`)** without Rami's explicit OK. They cost real money.
7. **Leave a handoff note** as your last commit: `docs/handoffs/<agent>-<topic>.md` with
   - what you changed and why,
   - how you tested it (what you ran, or "not tested"),
   - what you did NOT do or check, and any known risk.

## When you are done
Tell Rami: "Ready for review: branch `<agent>/<topic>`". Claude reviews it and merges it into the local `main` or sends back a fix list. The full check runs later, before the push.

## Clean up after a feature or a merge
The WSL disk lives on Rami's C: drive, which fills up. After each merge (reviewer) or finished feature (you):
- Remove the worktree: check `git status` there first, then `git worktree remove ../ramiwebdaw-<agent>-<topic>`, delete its `target/` if it survives, and `git branch -d <agent>/<topic>` once merged.
- Clear old app and test temp dirs (they reached 42 GB, 72k dirs, by 2026-12-05). Only when no app is running:
  ```
  pgrep -x rdaw-headless || find /tmp -maxdepth 1 -name 'rdaw-*' -user "$USER" -mmin +60 -exec rm -rf {} +
  ```
- If the main clone's `target/` passes 30 GB (`du -sh target`), run `cargo clean` (costs one full rebuild).
