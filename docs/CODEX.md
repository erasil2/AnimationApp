# Using AnimationApp with OpenAI Codex

Build the desktop application from the repository root as described in the [README](../README.md). Use the absolute path to the executable produced by your build. In Windows PowerShell, from the repository root:

```powershell
$exe = (Resolve-Path .\target\debug\animationapp.exe).Path
codex mcp add animationapp -- $exe --headless-mcp
codex mcp list
codex mcp get animationapp
```

If using the prebuilt Windows package, run PowerShell in the extracted folder and set `$exe = (Resolve-Path .\animationapp.exe).Path` before the `codex mcp add` command instead.

On macOS or Linux use the absolute path to `target/debug/animationapp`. This configures a local stdio server. To limit configuration to a project, the equivalent trusted project `.codex/config.toml` entry is:

```toml
[mcp_servers.animationapp]
command = "/absolute/path/to/animationapp"
args = ["--headless-mcp"]
```

Back up existing configuration before editing it and preserve other servers. Reconnect or start a new Codex session after changing the command or rebuilding. `--headless-mcp` runs separately from any GUI. For shared editor state configure `--mcp` and use the window launched by that MCP process.

Codex can use the repository's [AGENTS.md](../AGENTS.md). Read [MCP_WORKFLOW.md](../MCP_WORKFLOW.md) for examples and use the connected server's schemas. [OpenAI MCP documentation](https://developers.openai.com/codex/mcp/).
