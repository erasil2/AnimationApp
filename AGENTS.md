# Instructions for coding agents

Read [AGENT_INSTRUCTIONS.md](AGENT_INSTRUCTIONS.md) for the editor workflow and [MCP_WORKFLOW.md](MCP_WORKFLOW.md) for MCP schemas and examples. Use the actual `tools/list` schemas, as the running binary may differ from the checked-out source.

Keep user projects intact. Work in a separate output directory and save edited projects under a new name. Before replacing an open project, inspect its state and preserve unsaved work. Check the rig, names, coordinate spaces and limits before editing. Verify key poses, intermediate movement, contacts and collisions, and reopen the saved `.animproj`. Report what was tested and any remaining defects. Export to other formats only when requested.

For source changes run appropriate tests, including `cargo test --locked`. The desktop build is the default. A build without default features provides headless MCP only and cannot open the GUI or run `--animate`.
