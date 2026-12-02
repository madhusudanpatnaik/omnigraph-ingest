# 1. Relink or mark imported sources that disappear, delete the rest

Date: 2026-11-21. Status: accepted.

## Context

Imports load with `--mode merge`, which adds and updates but never removes. An imported Source's key is `file:<location fingerprint>:<content fingerprint>`, so every edited, moved or deleted file leaves its old Source behind, with its passages. Over repeated refreshes, searches return more and more stale text.

Omnigraph has no built-in way to remove rows a source no longer contains. `--mode overwrite` replaces the whole graph, including hand-recorded decisions and tasks, and `cleanup` only reclaims storage versions. We requested an origin-scoped `sync` load upstream: [ModernRelay/omnigraph#1503](https://github.com/ModernRelay/omnigraph/issues/1503).

Deleting a stale Source isn't always right. Decisions must link to the source they were based on, and a checked task links to where it was requested. Keeping old Sources just because something links to them would keep stale paths, while dropping the links loses the evidence.

## Decision

After loading a new import onto a review branch, `omnigraph-ingest prune` handles each imported Source (`file:` key, under the import's folders) that the new manifest no longer contains:

1. **Relink.** Links from decisions and checked tasks move to the file's current version: same location fingerprint (the file was edited), otherwise same content fingerprint (it was moved or renamed). The plan marks relinks whose content changed.
2. **Mark gone.** A Source that is still linked after that keeps its passages and gets `goneSince` set. This happens when a file was deleted, or moved and edited, so there's no match. The canonical Source whose text it relies on is kept and marked too. `goneSince` is an optional `DateTime` on `Source`.
3. **Delete.** Every other stale Source is deleted with its passages, along with unchecked imported tasks that only linked to deleted sources.

Hand-made sources (keys not starting with `file:`) and sources outside the import's folders are never touched. The command writes a plan first and only applies it with `--apply`, on a review branch.

## Consequences

- Searches stop returning outdated imported text, and links stay on current paths where possible.
- A decision can end up pointing at newer text than it was recorded against. The relink is listed in the plan, and the older text stays in commit history.
- Sources marked gone stay searchable. Queries that should hide them filter on `goneSince is null`.
- A file that was both moved and edited isn't matched automatically. It's marked gone, and its links can be moved to the new Source by hand.
- If Omnigraph adds an origin-scoped sync load, the delete step can move into the load; relinking and marking stay in this tool.
