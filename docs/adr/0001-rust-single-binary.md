# Build the plugin as one Rust binary

The specification suggested TypeScript, but Herdr plugins are plain executables and the sibling plugin Reviewer ships a Rust binary the same way. We chose Rust with ratatui so installation is one compiled file with no runtime, matching Reviewer's build and update path. A rewrite later would touch every module, so this is hard to undo.
