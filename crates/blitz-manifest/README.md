# blitz-manifest

Canonical manifest parsing, validation, and program-facing code generation for Blitz MCP:

- Validates `blitz.manifest/v1` documents against strict schema and numeric grammar (`int53`, `decimal_string`, `id_string`, `protocol_number`) rules.
- Supports read operations, write operations with `ActionSpec` (`domain`, `staged`, `requires_confirmation`, `long_running`, `external_effects`), and `DirectTool` shortcut declarations.
- Generates deterministic TypeScript declarations (`declarations`, `write_declarations`), combined `sdk_document` for MCP `resources/read`, and revisioned `help` payloads.
- Ships the `blitz-gen` CLI (`blitz-gen manifest.json --out dir/ [--check]`).

Part of [Blitz MCP](https://github.com/dravengarden/blitz-mcp).
