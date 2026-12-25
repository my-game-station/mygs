# Contributing

Thank you for helping. Bug reports, fixes and ideas are welcome. For a larger change, please open an issue first, so
that nobody does work that will not fit.

## Before you write code

- [What MyGS is for](docs/PRODUCT_SPEC.md) has the principles that decide what gets in.
- [Architecture](docs/ARCHITECTURE.md) says which part owns what, [engineering standards](docs/ENGINEERING.md) how code
  is written, and [design](docs/design.md) how screens look and move. [Building](docs/BUILDING.md) has the commands.

## Where a change goes

- **A rule two apps need** goes into the host. The apps show and collect input.
- **A store** is a crate under `stores/` that passes the shared contract tests. No screen, setting or bridge command for
  one store alone.
- **An emulator or launcher** is an [add-on](docs/extensions/STANDARD.md) in its own repository.
- **A setting** is defined once, in `core/src/settings_registry.rs`. First ask whether MyGS can decide the value itself.
- **A route for paired devices** needs its line in the permission table in `mss/transport/src/feature.rs`.
- **A screen** is made from the shared components. If none fits, extend them.

## Rules

- Each behaviour has a test that fails without it. Tests touch no real home folder, network, game or clock.
- Formatting and lints are clean in both Rust workspaces.
- Fixes work for every game and store. No list of special games in the code.
- No password, token or full environment in a log or on a command line.
- A new library needs a reason and a line in [dependencies](docs/DEPENDENCIES.md).
- New code is MIT. Do not copy or translate code from projects under the GPL.

## Commits

One line that says what is different now, such as `A download that fails twice keeps its files`. Work on a branch and
open a pull request against `main`. Say what you tested, on which system, and what you could not test.

## Security

Please do not open a public issue for a security problem. Use **Report a vulnerability** on the repository's Security page.
