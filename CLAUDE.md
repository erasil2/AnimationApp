# Claude Code instructions

This is AnimationApp, a Rust editor and MCP server for skeletal animation. Read [AGENTS.md](AGENTS.md), [AGENT_INSTRUCTIONS.md](AGENT_INSTRUCTIONS.md), and the relevant section of [MCP_WORKFLOW.md](MCP_WORKFLOW.md) before operating on an animation. Use `tools/list` as the source of truth for the running server.

Preserve original files, use an independent output directory and save a new `.animproj`. Inspect the rig before posing, evaluate movement between keyframes, verify contacts and configured collision pairs, and reopen the final project. State unverified steps and known limitations. The headless server and a separately launched GUI do not share state. For shared GUI state launch the server with `--mcp`.

For setup and platform-specific commands see [docs/CLAUDE.md](docs/CLAUDE.md).
