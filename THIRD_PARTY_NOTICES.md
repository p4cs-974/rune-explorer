# Third-party notices

## @pierre/trees (built-in file-tree icon set)

- **Project:** @pierre/trees 1.4.0 (`packages/trees`), part of [pierrecomputer/pierre](https://github.com/pierrecomputer/pierre)
- **Commit:** `12418f64d38790b854c453d618b1687ee942f4c6` (npm tarball `@pierre/trees@1.4.0`, shasum `efb16143dd29da17c0d9781df6996f23d100edf8`)
- **License:** Apache License 2.0 (full text in `assets/icons/pierre/LICENSE`)
- **Copyright:** Copyright 2025 Pierre Computer Company
- **Upstream NOTICE:** copied verbatim to `assets/icons/pierre/NOTICE` and reproduced below.

The vendored files are the standalone SVG forms of the complete-set monochrome symbols used by
`src/icons.rs`, extracted from `packages/trees/src/builtInIcons.ts` with classes stripped, wrapped
in `<svg viewBox="0 0 16 16">`, and (for `nextjs`) with the `<defs><linearGradient>` fade normalized
to a solid `currentColor` fill so it passes Rune's SVG sanitizer. Per-token colours come from
`packages/trees/src/style.css` (`--trees-file-icon-color-<token>`).

Vendored files (47 SVGs): `assets/icons/pierre/astro.svg`, `assets/icons/pierre/bash.svg`, `assets/icons/pierre/bun.svg`, `assets/icons/pierre/c.svg`, `assets/icons/pierre/cpp.svg`, `assets/icons/pierre/css.svg`, `assets/icons/pierre/database.svg`, `assets/icons/pierre/default.svg`, `assets/icons/pierre/docker.svg`, `assets/icons/pierre/eslint.svg`, `assets/icons/pierre/folder.svg`, `assets/icons/pierre/font.svg`, `assets/icons/pierre/git.svg`, `assets/icons/pierre/go.svg`, `assets/icons/pierre/graphql.svg`, `assets/icons/pierre/html.svg`, `assets/icons/pierre/image.svg`, `assets/icons/pierre/javascript-test.svg`, `assets/icons/pierre/javascript.svg`, `assets/icons/pierre/json.svg`, `assets/icons/pierre/kotlin.svg`, `assets/icons/pierre/markdown.svg`, `assets/icons/pierre/nextjs.svg`, `assets/icons/pierre/npm.svg`, `assets/icons/pierre/pnpm.svg`, `assets/icons/pierre/prettier.svg`, `assets/icons/pierre/prisma.svg`, `assets/icons/pierre/python.svg`, `assets/icons/pierre/react.svg`, `assets/icons/pierre/ruby.svg`, `assets/icons/pierre/rust.svg`, `assets/icons/pierre/sass.svg`, `assets/icons/pierre/svelte.svg`, `assets/icons/pierre/svg.svg`, `assets/icons/pierre/swift.svg`, `assets/icons/pierre/table.svg`, `assets/icons/pierre/tailwind.svg`, `assets/icons/pierre/terraform.svg`, `assets/icons/pierre/text.svg`, `assets/icons/pierre/typescript-test.svg`, `assets/icons/pierre/typescript.svg`, `assets/icons/pierre/vite.svg`, `assets/icons/pierre/vue.svg`, `assets/icons/pierre/wasm.svg`, `assets/icons/pierre/yml.svg`, `assets/icons/pierre/zig.svg`, `assets/icons/pierre/zip.svg`, plus `assets/icons/pierre/LICENSE` and
`assets/icons/pierre/NOTICE`.

### Required upstream NOTICE text

```
This project includes some code derived from
[@headless-tree/core](https://github.com/lukasbach/headless-tree).

The initial version of this project used `headless-tree` as the underlying tree
implementation. We have since written our own core at `packages/path-store`, but
many of the best ideas from `headless-tree` made their way to `path-store` and
`trees`. It's hard to identify exactly which code this is at this point, but
definitely things like the drag and drop implementation and the general list
approach to rendering and I'm sure more. The work that `@lukasbach` has
contributed to this space is greatly appreciated. `<3`

Original license for `headless-tree/core`:

```
MIT License

Copyright (c) 2023 Lukas Bach

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

The built-in file artwork comes from
[Pierre VS Code Icons](https://github.com/pierrecomputer/vscode-icons).

MIT License

Copyright (c) 2026 The Pierre Computer Company

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## @pierre/vscode-icons (artwork source)

- **Project:** [pierrecomputer/vscode-icons](https://github.com/pierrecomputer/vscode-icons) (`@pierre/vscode-icons` 0.0.14)
- **Commit:** `ef79f2398ece83496051ab0644fe3a61cce2f5f6`
- **License:** MIT (full text in `assets/icons/pierre/LICENSE`)
- **Copyright:** Copyright (c) 2026 The Pierre Computer Company

The built-in icon artwork in `@pierre/trees` is generated from this project's SVGs
(`packages/trees/scripts/generate-built-in-icons.ts`); the same files listed above are therefore
also covered by this MIT license and copyright notice:

```
MIT License

Copyright (c) 2026 The Pierre Computer Company

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## @pierre/icons (researched, not vendored)

- **Project:** [pierrecomputer/icons](https://github.com/pierrecomputer/icons) (`@pierre/icons` 2.0.0-beta.6)
- **Commit:** `aae3cf53449ae2a9e13155e64aea5ca4b9a005db`
- **License:** Apache License 2.0
- **Copyright:** Copyright 2026 Pierre Computer Company
- **Vendored files:** none. This is a general UI icon library and is not what `@pierre/trees` uses for its file-tree icons.
