# ajlint

A small, fast linter and fixer for JS/TS, built in Rust on the `oxc` parser. It enforces AJ's conventions.

## Rules

| Rule | Fix | What it wants |
| --- | --- | --- |
| `blank-before-return` | auto | a blank line before `return` (unless it's first in the block) |
| `multiline-collections` | auto | arrays/objects (and destructuring) with 2+ entries listed one per line. Array holes (`[, a]`) aren't entries. A pair of plain names, member accesses, numbers or short strings (`[key, row.id]`) stays on one line. Destructured function parameters indent their entries two levels, with `}` back at the function's indent. Beside other parameters, every parameter goes on its own line instead. |
| `logical-spacing` | auto | blank lines between logical chunks: around multi-line blocks (`if`/`for`/`try`/functions/callbacks), and when the kind of statement changes (imports → types → declarations → calls → assertions (`expect`/`assert`) → control flow) |
| `jsx-props` | auto | JSX tags with 2+ props (or any prop spanning several lines) list one prop per line, with `>` / `/>` on its own line; 0–1 props stay inline. Multi-line JSX after `=`, `=>` or `return` is wrapped in `( )`, and as a sole call argument it moves onto its own lines inside the call's parens. A multi-line `&&` / `||` / `??` / `? :` inside `{ }` (as a child or a prop value), or a multi-line function call as a prop value, puts the braces on their own lines and wraps the JSX in `( )` |
| `jsx-child` | auto | a tag with exactly one child puts that child on its own line(s), except text of 3 words or fewer, which stays inline |
| `multiline-ternary` | auto | chained ternaries, and ternaries with a multi-line branch, start `?` and `:` on their own lines; a `??` chain of 3+ on a line over 120 characters lists one operand per line |
| `multiline-body-braces` | auto | `if` / `else` / `for` / `while` bodies that span lines need braces |
| `long-lines` | auto | on lines over 120 characters, breaks `const f = (…) =>` after the arrow, then splits named imports/re-exports, inline object types, ternaries, `&&` / `\|\|` chains, method chains, and call arguments and parameter lists (one per line, outermost first; calls already ending in a multi-line object or block stay attached; template arguments are left alone) |

A statement directly under `// @ts-expect-error`, `// @ts-ignore` or `// eslint-disable-next-line` is never reflowed by any rule, so the directive stays on the line it guards.

Imports are never separated by this rule. Consecutive statements of the same kind (a run of `const`s, a run of calls) stay together.

## Use in a project

```sh
npm i -D ajlint
npx ajlint check        # report, exit 1 if problems
npx ajlint fix          # auto-fix, then report what's left
npx ajlint fix src/a.ts # specific files/dirs
npx ajlint init         # write ajlint.toml
```

Add to `package.json` scripts: `"lint:aj": "ajlint fix"`.

For agents (paste into CLAUDE.md / AGENTS.md):

> After editing JS/TS files, run `npx ajlint fix <changed files>` and resolve any remaining reported problems.

## Config (`ajlint.toml`, optional)

```toml
[rules]
blank-before-return = true
multiline-collections = true
logical-spacing = true
jsx-props = true
jsx-child = true
multiline-ternary = true
multiline-body-braces = true
long-lines = true

[options]
indent = 2
trailing-comma = true
include-destructuring = true
include = ["src", "app/routes"]   # used when no paths are passed
ignore = ["src/generated/**"]   # gitignore-style globs
```

`node_modules`, `dist`, `build`, and `.gitignore`d files are skipped.

## Prettier

Prettier collapses short arrays back onto one line. Run `ajlint fix` *after* Prettier, or drop Prettier for those files.

## Release

Tag `vX.Y.Z` and push the tag. GitHub Actions builds macOS, Linux, and Windows binaries and publishes to npm (needs an `NPM_TOKEN` secret).
