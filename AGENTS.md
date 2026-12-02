# Desktop/Web UX Rules

- Deliver every user-visible feature for Desktop and Web in the same PR with equivalent UX. Keep information structure, copy semantics, visual hierarchy, interactions, runtime and exception states, and accessibility consistent. Responsive design may change layout only; it must not reduce functionality.
- Use shared backend view models and consistent identity semantics across both clients.
- Define and verify loading, empty, pending, partial, error, and stale states, including late-arriving events, on both clients.
- Test both clients. Use common semantic fixtures, screenshots, and cross-client verification for user-visible behavior.
- Do not add business logic to large files such as `reviewer.rs`, `db.rs`, `worker.rs`, `ui_detail.rs`, or `web.rs`; keep it in focused modules.
- Do not change the Kimi terminal unless explicitly requested.
- PR descriptions must list the impact on both Desktop and Web and call out anything that remains unverified.
