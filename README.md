# AnimationApp

AnimationApp is a desktop skeletal animation editor with a local Model Context Protocol (MCP) server. It can create built-in Roblox R6 and R15 avatars, import skinned GLB files, edit poses and keyframes, solve limb IK, work with props and collisions, and save editable `.animproj` projects.

The editor also includes curves and layers, balance and contacts, secondary motion, combat timing, montage and retargeting, camera cuts, previews, and export tools. Run `tools/list` against your binary for the exact supported operations.

The source and examples are in this repository. No access to a separate project repository is required.

## Build and run

For a prebuilt Windows x64 package, download the ZIP from [Releases](https://github.com/erasil2/AnimationApp/releases), extract it to a permanent directory and run `animationapp.exe`. The ZIP includes the executable, examples and documentation. Windows x64 was tested on the build machine; the package has not been verified on a clean Windows installation.

Install [Rust and Cargo](https://www.rust-lang.org/tools/install) and Git. On Windows, use a Rust toolchain with Visual Studio C++ Build Tools and a Windows SDK, or a compatible GNU toolchain. The GUI requires a graphical session and OpenGL. Other platforms need the system libraries required by their Rust desktop toolchain.

Clone the repository and build it:

```sh
git clone https://github.com/erasil2/AnimationApp.git
cd AnimationApp
cargo build --locked
cargo test --locked
```

On Windows:

```powershell
.\target\debug\animationapp.exe --help
.\target\debug\animationapp.exe
```

On macOS and Linux the binary is `target/debug/animationapp`. First build may require network access to crates.io. Windows x64 is the tested environment for this snapshot. Validate other platforms in your own environment.

## Automation

The default build includes the desktop editor, CLI and MCP server.

```text
animationapp                               Open the editor
animationapp project.animproj              Open a project in the editor
animationapp --mcp project.animproj        Editor and MCP in one process
animationapp --headless-mcp                MCP server without a window
animationapp --animate job.json out.animproj   Create a new project from a job
```

The output directory for `--animate` must already exist and support hard links. Use a new output filename. Read the JSON report and verify the resulting file. The output format preserves an editable project.

For a headless-only build use `cargo build --locked --no-default-features`. That build omits the GUI and `--animate`. Use a separate `CARGO_TARGET_DIR` if retaining both builds.

## AI agent setup

- [Claude Code setup](docs/CLAUDE.md)
- [OpenAI Codex setup](docs/CODEX.md)
- [Agent instructions](AGENT_INSTRUCTIONS.md)
- [MCP workflow and command examples](MCP_WORKFLOW.md)
- [Full Russian editor manual](README.ru.md)

MCP uses stdio. A headless process and an independently opened editor window have separate state. For a shared window and MCP session launch the server with `--mcp` and use the window opened by that server. Always use the current revision and schemas returned by the running server.

## Examples and exports

The [examples](examples/) directory includes R6 and R15 jobs, demo GLB rigs, and sample projects. For example:

```powershell
New-Item -ItemType Directory -Path .\output -Force
.\target\debug\animationapp.exe --animate .\examples\agent-r15.json .\output\r15.animproj
```

GLB export is built in. The Roblox Studio and Unreal Engine FBX profiles use a local Blender 4.2 or newer. Check the export report and validate the result in the target application. Exporting a model does not automatically publish it or create a Roblox Tool.

## Working safely with projects

Save a copy before editing another person's work. Inspect the skeleton and coordinate spaces before posing. Check movement between keys, contact points, configured collision pairs, and the reopened project. Collision volumes are approximations. Confirm any important contact with appropriate visual or geometric checks.

## License

AnimationApp is available under the [MIT License](LICENSE). Its dependencies have their own licenses.
