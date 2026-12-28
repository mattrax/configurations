<p align="center">
  <img src="https://raw.githubusercontent.com/mattrax/Mattrax/main/apps/mattrax/web/public/assets/brand/logo-rounded.png" alt="Mattrax" width="120" height="120" />
</p>

<p align="center">
  <strong>Every setting, described once.</strong>
</p>

<p align="center">
  <a href="https://mattrax.app"><strong>Website</strong></a> &bull;
  <a href="https://mattrax.app/docs/">Docs</a> &bull;
  <a href="https://mattrax.app/discord">Discord</a> &bull;
  <a href="https://github.com/mattrax/Mattrax">Mattrax</a>
</p>

---

Mattrax Configurations is the default set of policy definitions for
[Mattrax](https://github.com/mattrax/Mattrax). A definition describes something
you can configure on a device, such as an Apple payload, a Windows CSP, an
Android setting or an app's managed configuration. It lists every setting, the
values each one accepts and where it applies: which OS and version, supervised
or not, which enrollment type, Windows edition and Android management mode, and
whether it goes to the device or the user.

Mattrax uses these definitions to lint policies before they reach a device, and
the Mattrax editor uses them to build its forms and documentation.

## Features

- **Generated from upstream.** Apple, Microsoft, Android and app vendors publish what their platforms support. Importers turn that into one format, so new OS versions arrive with a regenerate and a review.
- **One format for everything.** Operating system settings and third-party apps like Chrome are described the same way, and you can write your own for any app.
- **Reviewed like code.** The generated definitions are committed, so every upstream change shows up in a pull request.
- **Checked in CI.** `mttx definitions validate` checks every definition on every change.
- **Versioned releases.** Each release publishes a processed bundle. Configurations pin an exact version, and a new major version tells you when to upgrade `mttx`.

## Using a release

Mattrax configurations list their definition sources in `mattrax.yaml`:

```yaml
definitions:
  - github: mattrax/configurations@1.0.0-beta.1
  - path: definitions/acme-app.yaml
```

Run `mttx definitions update` to move to the newest release that your `mttx` supports.

## Writing your own definitions

A definition source is a directory with a `definitions.yaml` manifest and one
definition per file:

```yaml
# definitions.yaml
format: 1
name: acme/definitions
version: 1.0.0
```

```yaml
# apps/acme.yaml
id: acme/com.acme.app
kind: apple_payload
target: com.acme.app
title: Acme
availability:
  macos: { introduced: "13.0" }
settings:
  - key: ServerURL
    type: string
    pattern: "^https://"
    required: true
```

Check it with `mttx definitions validate <dir>`, and print the JSON Schema for
your editor with `mttx definitions schema`.

## Layout

| Path | What it holds |
| --- | --- |
| `definitions/` | The definition source this repository releases. Generated files are committed. |
| `importers/` | The tools that turn upstream data into definitions. |
| `upstream.toml` | The upstream sources and the exact versions they are pinned to. |

## Contributing

Run the importers with `cargo run -p importers -- all`, review the diff, and
open a pull request. Hand-written definitions for third-party apps live under
`definitions/apps/`.

## License

The definitions and importers are available under the [MIT license](LICENSE).
Upstream data keeps its original license; see [NOTICE](NOTICE).