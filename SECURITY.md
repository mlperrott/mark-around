# Security policy

## Reporting a vulnerability

Please report security problems privately, not in a public issue: use
**Report a vulnerability** on the repository's
[Security tab](https://github.com/mlperrott/mark-around/security/advisories/new).
Include the MarkAround version or commit, your platform, and steps or a file
that reproduces the problem.

You should get a reply within a week. Once a fix is released, the advisory is
published with credit to you unless you ask otherwise.

## Supported versions

MarkAround is pre-release. Fixes go into `main` and the next release; older
builds are not patched.

## Scope

Areas where a bug is most likely to matter:

- **The Agent socket** (`markaround-ipc`): the per-user Unix socket or named
  pipe the `markaround` CLI uses. Another user on the machine must not be
  able to connect, read Documents or edit them.
- **Untrusted input**: opening a Markdown file, pasting HTML, dropping or
  rendering images, and the remote-image consent that blocks network fetches
  until you allow them.
- **Saving**: anything that writes bytes the user did not edit, writes outside
  the Document's file, or follows a link it should not (see
  [ADR-0002](docs/adr/0002-lossless-save-policy.md)).
