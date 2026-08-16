# dstune

A terminal model-picker for the [Pi coding agent](https://github.com/earendil-works/pi-coding-agent) config — and a run-tuner for [deepsec](https://github.com/vercel-labs/deepsec).

Point it at your existing `~/.pi/agent` configuration (`models.json`, `models-store.json`, `settings.json`) and it lists every model you actually have — grouped by provider, filtered by your `enabledModels` patterns — then walks you through model → thinking level → deepsec run settings, and prints ready-to-use flags.

```
┌ Providers ────────────┐┌ zai ────────────────────────────────────┐
│9router (14) ◆         ││glm-5-turbo — GLM-5-Turbo ⋅R             │
│zai (4) ◆              ││glm-5.2 — GLM-5.2 ⋅R                    │
└───────────────────────┘└──────────────────────────────────────────┘
        ┌ run settings — each file group gets its own agent ┐
        │ concurrency = 2        batch-size = —  (default)   │
        │ limit = —  (default)   ▸ start deepsec             │
        └────────────────────────────────────────────────────┘
```

## What it reads

- `models.json` — custom providers and models (full entries replace catalog entries; `modelOverrides` patch field-by-field)
- `models-store.json` — cached builtin provider catalogs
- `settings.json` — `enabledModels` patterns (exact, bare-id, and glob matching, case-insensitive — same semantics as Pi), `defaultModel` / `defaultThinkingLevel` preselections

No Pi config is modified. Read-only.

## Install

Requires Rust ≥ 1.85 (edition 2024) and an existing Pi agent config.

    cargo install --path .
    # or, once published / from your fork:
    cargo install --git https://github.com/edxeth/dstune

## Usage

Standalone — running the binary bare opens a command menu, then the
wizard for that command, and dstune runs deepsec itself (no shell
wrapper needed):

    dstune                    # menu: init · setup · process · revalidate ·
                              #        export · enrich · scan · triage ·
                              #        report · status · metrics

Scripting / wrapper mode (print flags instead of running):

    dstune                    # full TUI (human output)
    dstune --list             # non-interactive tree
    dstune --json             # machine-readable inventory
    dstune --format slug      # provider/model:level
    dstune --format deepsec   # --agent pi --model … --thinking-level …

Command-aware tuning (`--for` shows only the fields that command accepts — init/setup offer `--concurrency` + `--max-cost-usd`; process also `--batch-size`/`--limit`; revalidate also `--min-severity`):

    dstune --format deepsec --for revalidate

The TUI renders on stderr and prints the selection to stdout, so it composes with command substitution (fzf-style):

    deepsec init --yes --agent pi $(dstune --format deepsec)

A popular wrapper (zsh):

    ds() {
      local -a pflags
      case $1 in
        init|setup) pflags+=(--model-auth local) ;;
      esac
      case $1 in
        init|setup|process|revalidate)
          local out
          out=$(dstune --format deepsec --for "$1") || return 1
          pflags+=(${=out})
          ;;
      esac
      deepsec "$1" "${pflags[@]}" "${@:2}"
    }

## Keys

Browse: `↑/↓` move · `Tab/←→` switch pane · `Enter` select · `/` filter · `q` quit.
Thinking level: `↑/↓` then `Enter`.
Run settings: `↑/↓` field · `←/→` or digits to edit · `0` sets ∞ (no cap / one session / all files) · `d` resets to the deepsec default · `Tab` jumps to the start row · `Enter` on the start row launches.
`?` shows a context-aware key glossary anywhere.

## Compatibility

Linux and macOS. No platform-specific code; the terminal handling is crossterm/ratatui throughout.

## License

MIT
