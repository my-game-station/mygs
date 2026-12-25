# Shared download scheduler

`Scheduler::for_root` accepts the host's MyGS configuration root, for example
`~/.config/mygs`, and returns a root-scoped shared `Arc`. Providers must retain
that `Arc` for their lifetime. Preferences and intent are atomically persisted
to `downloads/state.json` with private permissions. Restored work reserves no
capacity until its provider reattaches. Registration retains the most recent
256 settled terminal entries and prunes older history. Active, stopping and
nonterminal jobs are preserved, including manual pauses, so completed history
cannot exhaust the 4096-entry queue limit over the host's lifetime.

Register a store-qualified `JobKey` with `RequestKind::User` or `Automatic`.
The returned watch receiver grants transport execution when
`receiver.borrow().should_run()` is true. On revocation, checkpoint and stop
the helper and its workers, then call `acknowledge_stopped`. A revoked grant
continues occupying a slot until that acknowledgement, preventing temporary
overlap beyond the configured limit. Wait for another running grant before
restarting the transfer. Do not suspend a helper while it retains shared locks.

`finish(key, success)` releases a stopped completed or failed operation.
`cancel` ends intent but waits for acknowledgement before releasing live
capacity. `detach` releases stopped work during host shutdown while retaining
intent. A resumed manual pause keeps its key; providers create new keys when
retrying terminal jobs. `register` preserves existing manual pause state.

`pause`, `resume`, `cancel`, `settings`, `save_settings`, `snapshots` and
`set_gaming` are synchronous and publish changed states through watchers only
after persistence succeeds. `resume` is an explicit user request and promotes
an automatic update to user priority. The host must combine all owned local
and streamed sessions before calling `set_gaming`: ending one of several active
sessions must keep gaming true. Providers own progress and installation records.

Defaults are three parallel transfers, gameplay pausing on, automatic updates
off. Background updates wait for capacity and cannot preempt user work. A new
user request at capacity revokes the oldest active grant. Free capacity admits
pending user requests, then automatically paused work in FIFO order, followed
by queued background updates. Manual and gameplay holds take precedence over
all admissions. Settings permit 1 through 32 parallel downloads.

`cargo test -p mygs-downloads` exercises policy and persistence with temporary
state, without accounts, network transfers or real game files. Store transport
fixtures live with each adapter; real download acceptance remains separate.
