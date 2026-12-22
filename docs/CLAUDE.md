# Using AnimationApp with Claude Code

Build the desktop application from the repository root as described in the [README](../README.md). Use the absolute path to the executable produced by your build. For a Windows PowerShell session, from the repository root:

```powershell
$exe = (Resolve-Path .\target\debug\animationapp.exe).Path
claude mcp add --transport stdio animationapp -- $exe --headless-mcp
claude mcp list
```

For macOS or Linux, replace the executable with the absolute path to `target/debug/animationapp`. The binary must be executable and any platform build dependencies must be installed.

The server is a local process. `--headless-mcp` has its own project state. To share state with an editor window, configure `--mcp` instead and use the window launched by that server. After changing the server command or rebuilding, reconnect or restart the client. Check `get_project` before replacing a project and preserve unsaved changes.

Claude Code loads the repository's [CLAUDE.md](../CLAUDE.md). Use [MCP_WORKFLOW.md](../MCP_WORKFLOW.md) for working examples, actual units and the verification workflow. Read the schemas exposed by the connected server. [Claude Code MCP documentation](https://code.claude.com/docs/en/mcp).
