# The TUI reads in the background; writes stay blocking

A slow or unreachable Server froze the whole TUI for up to 25 s per request. Every read now runs on a worker thread and comes back to the main loop (`jobs.rs`): the issue list, the full issue, connecting, the pickers and `d` downloads. Each kind has its own slot: only the newest request counts, at most four run at once so a stalled one does not hold up the next, and past that only the latest waits. Switching Connection cancels them and drops everything read from the old Server.

While the full issue is on its way the pane shows what the list already carries, and nothing can be changed from it: the allowed statuses come only with the full issue.

Writes, the Conflict check before them and the reload after them stay on the UI thread. Making them asynchronous would need a queue with its own ordering and a way to show several unfinished writes, which is more than the freeze costs; ADR-0012 is unchanged. Downloads for the Context handoff are part of sending it and block too.

Rejected: an async runtime (ureq and threads are enough for a handful of requests).
