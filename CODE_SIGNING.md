# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io/),
certificate by [SignPath Foundation](https://signpath.org/).

> Status: applied for. Until SignPath Foundation accepts the project,
> releases are not Authenticode-signed and Windows SmartScreen may warn.

## What is signed

Only files built from this repository by its release workflow
([.github/workflows/release.yml](.github/workflows/release.yml)) on GitHub
Actions, from a version tag:

- `cevirgec.exe`, the Windows program
- `cevirgec-<version>-windows-x64-setup.exe`, its installer

Nothing built elsewhere, and no third-party program, is signed under this
policy. The bundled fonts and the built-in term pack are data built into the
program, not separate programs.

Independently of Authenticode, every release file also carries a
[minisign](https://jedisct1.github.io/minisign/) signature (`.minisig`); the
app checks it before it installs an update (see the README, *Updates*).

## Team and roles

çevirgeç currently has one maintainer, who holds every role:

| Role | Who | What it means |
|------|-----|---------------|
| Author (committer) | [@semihturker0](https://github.com/semihturker0) | may change the source without further review |
| Reviewer | [@semihturker0](https://github.com/semihturker0) | reviews every change proposed by anyone else (pull requests) before it is merged |
| Approver | [@semihturker0](https://github.com/semihturker0) | approves each signing request by hand, release by release |

Everyone in these roles uses multi-factor authentication on GitHub and on
SignPath. Build scripts and workflow files are source code too and are
reviewed like it.

## Privacy

This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or
operating it. What it sends, and when, is listed in the README under
[Privacy](README.md#privacy).

## Reporting

If you find a signed file that was not built from this repository, or
believe a signature is misused, open an issue or write to the maintainer
through GitHub, and tell SignPath at support@signpath.io.
