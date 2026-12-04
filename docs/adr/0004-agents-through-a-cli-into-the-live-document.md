# Agents work through a CLI, on the live Document

Coding agents (Claude Code, Codex, Gemini CLI, Cursor and others) reach MarkAround through a small console binary, `markaround`, that talks to the running app over a per-user local socket (a named pipe on Windows), plus an Agent Skill that `markaround skill install` puts where the user's harnesses look (`~/.claude/skills`, `~/.agents/skills`). An Agent Edit is one or more exact-text replacements applied to the open Document's buffer, never to the file: it shows at once, is one undo step, and reaches disk only through an explicit save. Agents act only on open Documents; for other files they use their own tools.

We chose a CLI with a skill over an MCP server first. It costs an agent almost no context until it is used, works in any harness with a shell, and the socket it uses also gives Linux and Windows the single-instance forwarding they lacked: a second launch of the app hands its paths to the running one. MCP is the only route into ChatGPT outside Codex, so a later `markaround mcp` stdio subcommand wraps the same socket protocol. We rejected writing to disk and letting the external-change reload show the change. It collides with Dirty Documents and cannot be undone as a unit, and it would make agents bypass the lossless editing path (ADR-0002).

## Consequences

- The socket is on by default. A setting turns off Agent access, leaving only `open` so single-instance forwarding keeps working. Only the user's own account can open it, and it is never a TCP port.
- The CLI is a separate GPUI-free binary, because Windows GUI builds have no console. Installers put it on `PATH`. Messages are JSON lines carrying a protocol version.
- Undo works in Reading Mode, so an Agent Edit that lands there can be undone where it was seen.
- This is not a plugin system. The command set is fixed and no third-party code runs in the app, so PRD §8 still holds.
