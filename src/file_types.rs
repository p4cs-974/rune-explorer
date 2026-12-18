//! What a directory entry is: its Pierre file-tree icon and the Kind text, from one table so the
//! two always agree (see THIRD_PARTY_NOTICES.md for the icons).
//!
//! The art and the name/extension → icon mapping are the `complete` set of `@pierre/trees` 1.4.0
//! (`pierrecomputer/pierre` at 12418f64, `packages/trees/src/builtInIcons.ts` and `style.css`),
//! artwork from `@pierre/vscode-icons` (MIT). Icons are monochrome `currentColor` paths tinted per
//! token as `--trees-file-icon-color-<token>` does, light or dark per appearance. Lookup keeps
//! @pierre/trees's order: whole lower-case file name, then dotted suffixes from the longest (the
//! first `.`), else the default. A few extensions Pierre has no icon for keep the default icon but
//! name their kind. [`classify`] runs once per entry on the reader thread.
//!
//! Kind text for a row comes from its token unless the row names a more specific one.

use rune::{Color, Icon};

use crate::fs_reader::Kind;

/// A Pierre icon and its tint per appearance (`0xRRGGBB`).
pub struct Glyph {
    pub icon: Icon,
    light: u32,
    dark: u32,
}

impl Glyph {
    pub fn tint(&self, dark: bool) -> Color {
        Color::srgb(if dark { self.dark } else { self.light })
    }
}

/// An entry's icon and Kind column text.
pub struct FileType {
    pub glyph: &'static Glyph,
    pub kind: &'static str,
}

static DEFAULT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-default",
        include_str!("../assets/icons/pierre/default.svg"),
    ),
    light: 0x84848a,
    dark: 0xadadb1,
};
static FOLDER: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-folder",
        include_str!("../assets/icons/pierre/folder.svg"),
    ),
    light: 0x84848a,
    dark: 0xadadb1,
};
static RUST: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-rust",
        include_str!("../assets/icons/pierre/rust.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static TYPESCRIPT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-typescript",
        include_str!("../assets/icons/pierre/typescript.svg"),
    ),
    light: 0x1a85d4,
    dark: 0x69b1ff,
};
static REACT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-react",
        include_str!("../assets/icons/pierre/react.svg"),
    ),
    light: 0x1ca1c7,
    dark: 0x68cdf2,
};
static JAVASCRIPT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-javascript",
        include_str!("../assets/icons/pierre/javascript.svg"),
    ),
    light: 0xd5a910,
    dark: 0xffd452,
};
static JSON: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-json",
        include_str!("../assets/icons/pierre/json.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static MARKDOWN: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-markdown",
        include_str!("../assets/icons/pierre/markdown.svg"),
    ),
    light: 0x199f43,
    dark: 0x5ecc71,
};
static YML: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-yml",
        include_str!("../assets/icons/pierre/yml.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static PYTHON: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-python",
        include_str!("../assets/icons/pierre/python.svg"),
    ),
    light: 0x1a85d4,
    dark: 0x69b1ff,
};
static GO: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-go",
        include_str!("../assets/icons/pierre/go.svg"),
    ),
    light: 0x1ca1c7,
    dark: 0x68cdf2,
};
static SWIFT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-swift",
        include_str!("../assets/icons/pierre/swift.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static C: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-c",
        include_str!("../assets/icons/pierre/c.svg"),
    ),
    light: 0x1a85d4,
    dark: 0x69b1ff,
};
static CPP: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-cpp",
        include_str!("../assets/icons/pierre/cpp.svg"),
    ),
    light: 0x1a85d4,
    dark: 0x69b1ff,
};
static KOTLIN: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-kotlin",
        include_str!("../assets/icons/pierre/kotlin.svg"),
    ),
    light: 0xd32a61,
    dark: 0xff678d,
};
static RUBY: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-ruby",
        include_str!("../assets/icons/pierre/ruby.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static BASH: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-bash",
        include_str!("../assets/icons/pierre/bash.svg"),
    ),
    light: 0x199f43,
    dark: 0x5ecc71,
};
static HTML: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-html",
        include_str!("../assets/icons/pierre/html.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static CSS: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-css",
        include_str!("../assets/icons/pierre/css.svg"),
    ),
    light: 0x693acf,
    dark: 0x9d6afb,
};
static SASS: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-sass",
        include_str!("../assets/icons/pierre/sass.svg"),
    ),
    light: 0xd32a61,
    dark: 0xff678d,
};
static DATABASE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-database",
        include_str!("../assets/icons/pierre/database.svg"),
    ),
    light: 0xa631be,
    dark: 0xd568ea,
};
static ZIG: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-zig",
        include_str!("../assets/icons/pierre/zig.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static VUE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-vue",
        include_str!("../assets/icons/pierre/vue.svg"),
    ),
    light: 0x199f43,
    dark: 0x5ecc71,
};
static SVELTE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-svelte",
        include_str!("../assets/icons/pierre/svelte.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static TYPESCRIPT_TEST: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-typescript-test",
        include_str!("../assets/icons/pierre/typescript-test.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static JAVASCRIPT_TEST: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-javascript-test",
        include_str!("../assets/icons/pierre/javascript-test.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static TEXT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-text",
        include_str!("../assets/icons/pierre/text.svg"),
    ),
    light: 0x84848a,
    dark: 0xadadb1,
};
static TABLE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-table",
        include_str!("../assets/icons/pierre/table.svg"),
    ),
    light: 0x17a5af,
    dark: 0x64d1db,
};
static IMAGE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-image",
        include_str!("../assets/icons/pierre/image.svg"),
    ),
    light: 0xd32a61,
    dark: 0xff678d,
};
static SVG: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-svg",
        include_str!("../assets/icons/pierre/svg.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static ZIP: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-zip",
        include_str!("../assets/icons/pierre/zip.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static NPM: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-npm",
        include_str!("../assets/icons/pierre/npm.svg"),
    ),
    light: 0xd52c36,
    dark: 0xff6762,
};
static GIT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-git",
        include_str!("../assets/icons/pierre/git.svg"),
    ),
    light: 0xff8c5b,
    dark: 0xd5512f,
};
static DOCKER: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-docker",
        include_str!("../assets/icons/pierre/docker.svg"),
    ),
    light: 0x1a85d4,
    dark: 0x69b1ff,
};
static ASTRO: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-astro",
        include_str!("../assets/icons/pierre/astro.svg"),
    ),
    light: 0xa631be,
    dark: 0xd568ea,
};
static BUN: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-bun",
        include_str!("../assets/icons/pierre/bun.svg"),
    ),
    light: 0x594c5b,
    dark: 0x79697b,
};
static PNPM: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-pnpm",
        include_str!("../assets/icons/pierre/pnpm.svg"),
    ),
    light: 0xd47628,
    dark: 0xffa359,
};
static ESLINT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-eslint",
        include_str!("../assets/icons/pierre/eslint.svg"),
    ),
    light: 0x693acf,
    dark: 0x9d6afb,
};
static PRETTIER: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-prettier",
        include_str!("../assets/icons/pierre/prettier.svg"),
    ),
    light: 0x17a5af,
    dark: 0x64d1db,
};
static TAILWIND: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-tailwind",
        include_str!("../assets/icons/pierre/tailwind.svg"),
    ),
    light: 0x1ca1c7,
    dark: 0x68cdf2,
};
static VITE: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-vite",
        include_str!("../assets/icons/pierre/vite.svg"),
    ),
    light: 0xa631be,
    dark: 0xd568ea,
};
static NEXTJS: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-nextjs",
        include_str!("../assets/icons/pierre/nextjs.svg"),
    ),
    light: 0x84848a,
    dark: 0x84848a,
};
static FONT: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-font",
        include_str!("../assets/icons/pierre/font.svg"),
    ),
    light: 0x84848a,
    dark: 0x84848a,
};
static WASM: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-wasm",
        include_str!("../assets/icons/pierre/wasm.svg"),
    ),
    light: 0x693acf,
    dark: 0x9d6afb,
};
static GRAPHQL: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-graphql",
        include_str!("../assets/icons/pierre/graphql.svg"),
    ),
    light: 0xd32a61,
    dark: 0xff678d,
};
static TERRAFORM: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-terraform",
        include_str!("../assets/icons/pierre/terraform.svg"),
    ),
    light: 0x693acf,
    dark: 0x9d6afb,
};
static PRISMA: Glyph = Glyph {
    icon: Icon::svg(
        "file-tree-builtin-prisma",
        include_str!("../assets/icons/pierre/prisma.svg"),
    ),
    light: 0x1ca1c7,
    dark: 0x68cdf2,
};

static FOLDER_TYPE: FileType = FileType {
    glyph: &FOLDER,
    kind: "Folder",
};
static DOCUMENT: FileType = FileType {
    glyph: &DEFAULT,
    kind: "Document",
};
static ITEM: FileType = FileType {
    glyph: &DEFAULT,
    kind: "Item",
};

/// Whole lower-case file names, sorted for binary search.
static BY_NAME: &[(&str, FileType)] = &[
    (
        ".bash_profile",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        ".bashrc",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        ".dockerignore",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        ".eslintignore",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc.cjs",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc.js",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc.json",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc.yaml",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".eslintrc.yml",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        ".gitattributes",
        FileType {
            glyph: &GIT,
            kind: "Git Config",
        },
    ),
    (
        ".gitignore",
        FileType {
            glyph: &GIT,
            kind: "Git Ignore",
        },
    ),
    (
        ".gitkeep",
        FileType {
            glyph: &GIT,
            kind: "Git Config",
        },
    ),
    (
        ".gitmodules",
        FileType {
            glyph: &GIT,
            kind: "Git Config",
        },
    ),
    (
        ".npmignore",
        FileType {
            glyph: &NPM,
            kind: "npm Config",
        },
    ),
    (
        ".npmrc",
        FileType {
            glyph: &NPM,
            kind: "npm Config",
        },
    ),
    (
        ".prettierignore",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.cjs",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.js",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.json",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.mjs",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.toml",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.yaml",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".prettierrc.yml",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        ".terraform.lock.hcl",
        FileType {
            glyph: &TERRAFORM,
            kind: "Terraform",
        },
    ),
    (
        ".zprofile",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        ".zshenv",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        ".zshrc",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        "bun.lock",
        FileType {
            glyph: &BUN,
            kind: "Bun Lockfile",
        },
    ),
    (
        "bun.lockb",
        FileType {
            glyph: &BUN,
            kind: "Bun Lockfile",
        },
    ),
    (
        "bunfig.toml",
        FileType {
            glyph: &BUN,
            kind: "Bun Config",
        },
    ),
    (
        "compose.yaml",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        "compose.yml",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        "docker-compose.override.yml",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        "docker-compose.yaml",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        "docker-compose.yml",
        FileType {
            glyph: &DOCKER,
            kind: "Docker",
        },
    ),
    (
        "dockerfile",
        FileType {
            glyph: &DOCKER,
            kind: "Dockerfile",
        },
    ),
    (
        "eslint.config.cjs",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        "eslint.config.js",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        "eslint.config.mjs",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        "eslint.config.mts",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        "eslint.config.ts",
        FileType {
            glyph: &ESLINT,
            kind: "ESLint Config",
        },
    ),
    (
        "gemfile",
        FileType {
            glyph: &RUBY,
            kind: "Gemfile",
        },
    ),
    (
        "next.config.js",
        FileType {
            glyph: &NEXTJS,
            kind: "Next.js Config",
        },
    ),
    (
        "next.config.mjs",
        FileType {
            glyph: &NEXTJS,
            kind: "Next.js Config",
        },
    ),
    (
        "next.config.mts",
        FileType {
            glyph: &NEXTJS,
            kind: "Next.js Config",
        },
    ),
    (
        "next.config.ts",
        FileType {
            glyph: &NEXTJS,
            kind: "Next.js Config",
        },
    ),
    (
        "package-lock.json",
        FileType {
            glyph: &NPM,
            kind: "npm Lockfile",
        },
    ),
    (
        "package.json",
        FileType {
            glyph: &NPM,
            kind: "npm Package",
        },
    ),
    (
        "pnpm-lock.yaml",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Lockfile",
        },
    ),
    (
        "pnpm-lock.yml",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Lockfile",
        },
    ),
    (
        "pnpm-workspace.yaml",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Config",
        },
    ),
    (
        "pnpm-workspace.yml",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Config",
        },
    ),
    (
        "pnpmfile.cjs",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Config",
        },
    ),
    (
        "pnpmfile.js",
        FileType {
            glyph: &PNPM,
            kind: "pnpm Config",
        },
    ),
    (
        "prettier.config.cjs",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        "prettier.config.js",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        "prettier.config.mjs",
        FileType {
            glyph: &PRETTIER,
            kind: "Prettier Config",
        },
    ),
    (
        "prisma.config.cjs",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "prisma.config.cts",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "prisma.config.js",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "prisma.config.mjs",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "prisma.config.mts",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "prisma.config.ts",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "rakefile",
        FileType {
            glyph: &RUBY,
            kind: "Rakefile",
        },
    ),
    (
        "readme.md",
        FileType {
            glyph: &MARKDOWN,
            kind: "Markdown",
        },
    ),
    (
        "tailwind.config.cjs",
        FileType {
            glyph: &TAILWIND,
            kind: "Tailwind Config",
        },
    ),
    (
        "tailwind.config.js",
        FileType {
            glyph: &TAILWIND,
            kind: "Tailwind Config",
        },
    ),
    (
        "tailwind.config.mjs",
        FileType {
            glyph: &TAILWIND,
            kind: "Tailwind Config",
        },
    ),
    (
        "tailwind.config.ts",
        FileType {
            glyph: &TAILWIND,
            kind: "Tailwind Config",
        },
    ),
    (
        "vite.config.js",
        FileType {
            glyph: &VITE,
            kind: "Vite Config",
        },
    ),
    (
        "vite.config.mjs",
        FileType {
            glyph: &VITE,
            kind: "Vite Config",
        },
    ),
    (
        "vite.config.mts",
        FileType {
            glyph: &VITE,
            kind: "Vite Config",
        },
    ),
    (
        "vite.config.ts",
        FileType {
            glyph: &VITE,
            kind: "Vite Config",
        },
    ),
];

/// Lower-case extensions (multi-dot ones like `test.ts` included), sorted for binary search.
static BY_EXTENSION: &[(&str, FileType)] = &[
    (
        "7z",
        FileType {
            glyph: &ZIP,
            kind: "7-Zip Archive",
        },
    ),
    (
        "app",
        FileType {
            glyph: &DEFAULT,
            kind: "Application",
        },
    ),
    (
        "astro",
        FileType {
            glyph: &ASTRO,
            kind: "Astro",
        },
    ),
    (
        "authors",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "avif",
        FileType {
            glyph: &IMAGE,
            kind: "AVIF Image",
        },
    ),
    (
        "bash",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        "bmp",
        FileType {
            glyph: &IMAGE,
            kind: "BMP Image",
        },
    ),
    (
        "bz2",
        FileType {
            glyph: &ZIP,
            kind: "Bzip2 Archive",
        },
    ),
    (
        "c",
        FileType {
            glyph: &C,
            kind: "C",
        },
    ),
    (
        "cc",
        FileType {
            glyph: &CPP,
            kind: "C++",
        },
    ),
    (
        "cfg",
        FileType {
            glyph: &TEXT,
            kind: "Configuration",
        },
    ),
    (
        "changelog",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "cjs",
        FileType {
            glyph: &JAVASCRIPT,
            kind: "CommonJS",
        },
    ),
    (
        "conf",
        FileType {
            glyph: &TEXT,
            kind: "Configuration",
        },
    ),
    (
        "contributors",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "cpp",
        FileType {
            glyph: &CPP,
            kind: "C++",
        },
    ),
    (
        "csh",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        "css",
        FileType {
            glyph: &CSS,
            kind: "CSS",
        },
    ),
    (
        "csv",
        FileType {
            glyph: &TABLE,
            kind: "CSV",
        },
    ),
    (
        "cts",
        FileType {
            glyph: &TYPESCRIPT,
            kind: "TypeScript (CommonJS)",
        },
    ),
    (
        "cxx",
        FileType {
            glyph: &CPP,
            kind: "C++",
        },
    ),
    (
        "db",
        FileType {
            glyph: &DATABASE,
            kind: "Database",
        },
    ),
    (
        "dmg",
        FileType {
            glyph: &DEFAULT,
            kind: "Disk Image",
        },
    ),
    (
        "docx",
        FileType {
            glyph: &DEFAULT,
            kind: "Word Document",
        },
    ),
    (
        "editorconfig",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "env",
        FileType {
            glyph: &TEXT,
            kind: "Environment File",
        },
    ),
    (
        "env.development",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "env.local",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "env.production",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "eot",
        FileType {
            glyph: &FONT,
            kind: "Web Font",
        },
    ),
    (
        "erb",
        FileType {
            glyph: &RUBY,
            kind: "Ruby",
        },
    ),
    (
        "fish",
        FileType {
            glyph: &BASH,
            kind: "Fish Script",
        },
    ),
    (
        "gemspec",
        FileType {
            glyph: &RUBY,
            kind: "Ruby",
        },
    ),
    (
        "gif",
        FileType {
            glyph: &IMAGE,
            kind: "GIF Image",
        },
    ),
    (
        "go",
        FileType {
            glyph: &GO,
            kind: "Go",
        },
    ),
    (
        "gql",
        FileType {
            glyph: &GRAPHQL,
            kind: "GraphQL",
        },
    ),
    (
        "graphql",
        FileType {
            glyph: &GRAPHQL,
            kind: "GraphQL",
        },
    ),
    (
        "gz",
        FileType {
            glyph: &ZIP,
            kind: "Gzip Archive",
        },
    ),
    (
        "h",
        FileType {
            glyph: &C,
            kind: "C Header",
        },
    ),
    (
        "heic",
        FileType {
            glyph: &DEFAULT,
            kind: "HEIC Image",
        },
    ),
    (
        "hh",
        FileType {
            glyph: &CPP,
            kind: "C++ Header",
        },
    ),
    (
        "hpp",
        FileType {
            glyph: &CPP,
            kind: "C++ Header",
        },
    ),
    (
        "htm",
        FileType {
            glyph: &HTML,
            kind: "HTML",
        },
    ),
    (
        "html",
        FileType {
            glyph: &HTML,
            kind: "HTML",
        },
    ),
    (
        "hxx",
        FileType {
            glyph: &CPP,
            kind: "C++ Header",
        },
    ),
    (
        "icns",
        FileType {
            glyph: &IMAGE,
            kind: "Apple Icon Image",
        },
    ),
    (
        "ico",
        FileType {
            glyph: &IMAGE,
            kind: "Icon Image",
        },
    ),
    (
        "ini",
        FileType {
            glyph: &TEXT,
            kind: "Configuration",
        },
    ),
    (
        "inl",
        FileType {
            glyph: &CPP,
            kind: "C++",
        },
    ),
    (
        "jar",
        FileType {
            glyph: &ZIP,
            kind: "Java Archive",
        },
    ),
    (
        "java",
        FileType {
            glyph: &DEFAULT,
            kind: "Java",
        },
    ),
    (
        "jpeg",
        FileType {
            glyph: &IMAGE,
            kind: "JPEG Image",
        },
    ),
    (
        "jpg",
        FileType {
            glyph: &IMAGE,
            kind: "JPEG Image",
        },
    ),
    (
        "js",
        FileType {
            glyph: &JAVASCRIPT,
            kind: "JavaScript",
        },
    ),
    (
        "json",
        FileType {
            glyph: &JSON,
            kind: "JSON",
        },
    ),
    (
        "json5",
        FileType {
            glyph: &JSON,
            kind: "JSON5",
        },
    ),
    (
        "jsonc",
        FileType {
            glyph: &JSON,
            kind: "JSON",
        },
    ),
    (
        "jsonl",
        FileType {
            glyph: &JSON,
            kind: "JSON Lines",
        },
    ),
    (
        "jsx",
        FileType {
            glyph: &REACT,
            kind: "JavaScript React",
        },
    ),
    (
        "key",
        FileType {
            glyph: &DEFAULT,
            kind: "Keynote Presentation",
        },
    ),
    (
        "ksh",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        "kt",
        FileType {
            glyph: &KOTLIN,
            kind: "Kotlin",
        },
    ),
    (
        "kts",
        FileType {
            glyph: &KOTLIN,
            kind: "Kotlin",
        },
    ),
    (
        "less",
        FileType {
            glyph: &CSS,
            kind: "Less",
        },
    ),
    (
        "license",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "lock",
        FileType {
            glyph: &DEFAULT,
            kind: "Lock File",
        },
    ),
    (
        "log",
        FileType {
            glyph: &TEXT,
            kind: "Log File",
        },
    ),
    (
        "lua",
        FileType {
            glyph: &DEFAULT,
            kind: "Lua",
        },
    ),
    (
        "m4a",
        FileType {
            glyph: &DEFAULT,
            kind: "MPEG-4 Audio",
        },
    ),
    (
        "markdown",
        FileType {
            glyph: &MARKDOWN,
            kind: "Markdown",
        },
    ),
    (
        "md",
        FileType {
            glyph: &MARKDOWN,
            kind: "Markdown",
        },
    ),
    (
        "mdx",
        FileType {
            glyph: &MARKDOWN,
            kind: "MDX",
        },
    ),
    (
        "mdx.tsx",
        FileType {
            glyph: &MARKDOWN,
            kind: "Markdown",
        },
    ),
    (
        "mjs",
        FileType {
            glyph: &JAVASCRIPT,
            kind: "JavaScript Module",
        },
    ),
    (
        "mov",
        FileType {
            glyph: &DEFAULT,
            kind: "QuickTime Movie",
        },
    ),
    (
        "mp3",
        FileType {
            glyph: &DEFAULT,
            kind: "MP3 Audio",
        },
    ),
    (
        "mp4",
        FileType {
            glyph: &DEFAULT,
            kind: "MPEG-4 Movie",
        },
    ),
    (
        "mts",
        FileType {
            glyph: &TYPESCRIPT,
            kind: "TypeScript Module",
        },
    ),
    (
        "numbers",
        FileType {
            glyph: &DEFAULT,
            kind: "Numbers Spreadsheet",
        },
    ),
    (
        "ods",
        FileType {
            glyph: &TABLE,
            kind: "OpenDocument Spreadsheet",
        },
    ),
    (
        "otf",
        FileType {
            glyph: &FONT,
            kind: "OpenType Font",
        },
    ),
    (
        "pages",
        FileType {
            glyph: &DEFAULT,
            kind: "Pages Document",
        },
    ),
    (
        "pdf",
        FileType {
            glyph: &DEFAULT,
            kind: "PDF Document",
        },
    ),
    (
        "php",
        FileType {
            glyph: &DEFAULT,
            kind: "PHP",
        },
    ),
    (
        "png",
        FileType {
            glyph: &IMAGE,
            kind: "PNG Image",
        },
    ),
    (
        "postcss",
        FileType {
            glyph: &CSS,
            kind: "PostCSS",
        },
    ),
    (
        "pptx",
        FileType {
            glyph: &DEFAULT,
            kind: "PowerPoint Presentation",
        },
    ),
    (
        "prisma",
        FileType {
            glyph: &PRISMA,
            kind: "Prisma",
        },
    ),
    (
        "py",
        FileType {
            glyph: &PYTHON,
            kind: "Python",
        },
    ),
    (
        "pyi",
        FileType {
            glyph: &PYTHON,
            kind: "Python",
        },
    ),
    (
        "pyw",
        FileType {
            glyph: &PYTHON,
            kind: "Python",
        },
    ),
    (
        "pyx",
        FileType {
            glyph: &PYTHON,
            kind: "Python",
        },
    ),
    (
        "rake",
        FileType {
            glyph: &RUBY,
            kind: "Ruby",
        },
    ),
    (
        "rar",
        FileType {
            glyph: &ZIP,
            kind: "RAR Archive",
        },
    ),
    (
        "rb",
        FileType {
            glyph: &RUBY,
            kind: "Ruby",
        },
    ),
    (
        "rs",
        FileType {
            glyph: &RUST,
            kind: "Rust",
        },
    ),
    (
        "rst",
        FileType {
            glyph: &TEXT,
            kind: "Text",
        },
    ),
    (
        "rtf",
        FileType {
            glyph: &TEXT,
            kind: "Rich Text",
        },
    ),
    (
        "sass",
        FileType {
            glyph: &SASS,
            kind: "Sass",
        },
    ),
    (
        "scss",
        FileType {
            glyph: &SASS,
            kind: "Sass",
        },
    ),
    (
        "sh",
        FileType {
            glyph: &BASH,
            kind: "Shell Script",
        },
    ),
    (
        "spec.js",
        FileType {
            glyph: &JAVASCRIPT_TEST,
            kind: "JavaScript Test",
        },
    ),
    (
        "spec.jsx",
        FileType {
            glyph: &JAVASCRIPT_TEST,
            kind: "JavaScript Test",
        },
    ),
    (
        "spec.ts",
        FileType {
            glyph: &TYPESCRIPT_TEST,
            kind: "TypeScript Test",
        },
    ),
    (
        "spec.tsx",
        FileType {
            glyph: &TYPESCRIPT_TEST,
            kind: "TypeScript Test",
        },
    ),
    (
        "sql",
        FileType {
            glyph: &DATABASE,
            kind: "SQL",
        },
    ),
    (
        "sqlite",
        FileType {
            glyph: &DATABASE,
            kind: "SQLite Database",
        },
    ),
    (
        "sqlite3",
        FileType {
            glyph: &DATABASE,
            kind: "SQLite Database",
        },
    ),
    (
        "styl",
        FileType {
            glyph: &CSS,
            kind: "Stylus",
        },
    ),
    (
        "svelte",
        FileType {
            glyph: &SVELTE,
            kind: "Svelte",
        },
    ),
    (
        "svg",
        FileType {
            glyph: &SVG,
            kind: "SVG Image",
        },
    ),
    (
        "swift",
        FileType {
            glyph: &SWIFT,
            kind: "Swift",
        },
    ),
    (
        "tar",
        FileType {
            glyph: &ZIP,
            kind: "Tar Archive",
        },
    ),
    (
        "test.js",
        FileType {
            glyph: &JAVASCRIPT_TEST,
            kind: "JavaScript Test",
        },
    ),
    (
        "test.jsx",
        FileType {
            glyph: &JAVASCRIPT_TEST,
            kind: "JavaScript Test",
        },
    ),
    (
        "test.ts",
        FileType {
            glyph: &TYPESCRIPT_TEST,
            kind: "TypeScript Test",
        },
    ),
    (
        "test.tsx",
        FileType {
            glyph: &TYPESCRIPT_TEST,
            kind: "TypeScript Test",
        },
    ),
    (
        "tf",
        FileType {
            glyph: &TERRAFORM,
            kind: "Terraform",
        },
    ),
    (
        "tfstate",
        FileType {
            glyph: &TERRAFORM,
            kind: "Terraform",
        },
    ),
    (
        "tfvars",
        FileType {
            glyph: &TERRAFORM,
            kind: "Terraform",
        },
    ),
    (
        "tgz",
        FileType {
            glyph: &ZIP,
            kind: "Gzip Archive",
        },
    ),
    (
        "tif",
        FileType {
            glyph: &IMAGE,
            kind: "TIFF Image",
        },
    ),
    (
        "tiff",
        FileType {
            glyph: &IMAGE,
            kind: "TIFF Image",
        },
    ),
    (
        "toml",
        FileType {
            glyph: &DEFAULT,
            kind: "TOML",
        },
    ),
    (
        "ts",
        FileType {
            glyph: &TYPESCRIPT,
            kind: "TypeScript",
        },
    ),
    (
        "tsv",
        FileType {
            glyph: &TABLE,
            kind: "TSV",
        },
    ),
    (
        "tsx",
        FileType {
            glyph: &REACT,
            kind: "TypeScript React",
        },
    ),
    (
        "ttf",
        FileType {
            glyph: &FONT,
            kind: "TrueType Font",
        },
    ),
    (
        "txt",
        FileType {
            glyph: &TEXT,
            kind: "Plain Text",
        },
    ),
    (
        "vue",
        FileType {
            glyph: &VUE,
            kind: "Vue",
        },
    ),
    (
        "war",
        FileType {
            glyph: &ZIP,
            kind: "Java Archive",
        },
    ),
    (
        "wasm",
        FileType {
            glyph: &WASM,
            kind: "WebAssembly",
        },
    ),
    (
        "wast",
        FileType {
            glyph: &WASM,
            kind: "WebAssembly",
        },
    ),
    (
        "wat",
        FileType {
            glyph: &WASM,
            kind: "WebAssembly",
        },
    ),
    (
        "wav",
        FileType {
            glyph: &DEFAULT,
            kind: "WAVE Audio",
        },
    ),
    (
        "webp",
        FileType {
            glyph: &IMAGE,
            kind: "WebP Image",
        },
    ),
    (
        "woff",
        FileType {
            glyph: &FONT,
            kind: "Web Font",
        },
    ),
    (
        "woff2",
        FileType {
            glyph: &FONT,
            kind: "Web Font",
        },
    ),
    (
        "xhtml",
        FileType {
            glyph: &HTML,
            kind: "HTML",
        },
    ),
    (
        "xls",
        FileType {
            glyph: &TABLE,
            kind: "Excel Spreadsheet",
        },
    ),
    (
        "xlsx",
        FileType {
            glyph: &TABLE,
            kind: "Excel Spreadsheet",
        },
    ),
    (
        "xml",
        FileType {
            glyph: &DEFAULT,
            kind: "XML",
        },
    ),
    (
        "xz",
        FileType {
            glyph: &ZIP,
            kind: "XZ Archive",
        },
    ),
    (
        "yaml",
        FileType {
            glyph: &YML,
            kind: "YAML",
        },
    ),
    (
        "yml",
        FileType {
            glyph: &YML,
            kind: "YAML",
        },
    ),
    (
        "zig",
        FileType {
            glyph: &ZIG,
            kind: "Zig",
        },
    ),
    (
        "zip",
        FileType {
            glyph: &ZIP,
            kind: "ZIP Archive",
        },
    ),
    (
        "zsh",
        FileType {
            glyph: &BASH,
            kind: "Zsh Script",
        },
    ),
];

fn find(table: &'static [(&str, FileType)], key: &str) -> Option<&'static FileType> {
    table
        .binary_search_by(|(k, _)| k.cmp(&key))
        .ok()
        .map(|i| &table[i].1)
}

const NAME_BUF: usize = 255;

/// The type of an entry named `name`: folders (and symlinks to folders) are folders, files and
/// symlinks to files map by name. Allocation-free; runs on the reader thread.
pub fn classify(name: &str, kind: Kind) -> &'static FileType {
    match kind {
        Kind::Dir | Kind::SymlinkDir => return &FOLDER_TYPE,
        Kind::Other => return &ITEM,
        Kind::File | Kind::Symlink => {}
    }
    let mut buf = [0u8; NAME_BUF];
    let Some(lower) = buf.get_mut(..name.len()) else {
        return &DOCUMENT;
    };
    for (dst, src) in lower.iter_mut().zip(name.bytes()) {
        *dst = src.to_ascii_lowercase();
    }
    // ASCII lower-casing keeps UTF-8 valid.
    let name = std::str::from_utf8(lower).unwrap_or(name);
    if let Some(t) = find(BY_NAME, name) {
        return t;
    }
    name.match_indices('.')
        .find_map(|(i, _)| find(BY_EXTENSION, &name[i + 1..]))
        .unwrap_or(&DOCUMENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> &'static FileType {
        classify(name, Kind::File)
    }

    fn same(a: &FileType, b: &Glyph) -> bool {
        std::ptr::eq(a.glyph, b)
    }

    #[test]
    fn tables_are_sorted_and_unique() {
        for table in [BY_NAME, BY_EXTENSION] {
            assert!(table.windows(2).all(|w| w[0].0 < w[1].0));
        }
    }

    #[test]
    fn icon_and_kind_come_from_one_row() {
        for (name, kind, glyph) in [
            ("app.tsx", "TypeScript React", &REACT),
            ("view.jsx", "JavaScript React", &REACT),
            ("server.go", "Go", &GO),
            ("schema.sql", "SQL", &DATABASE),
            ("style.css", "CSS", &CSS),
            ("theme.scss", "Sass", &SASS),
            ("main.rs", "Rust", &RUST),
            ("photo.PNG", "PNG Image", &IMAGE),
            ("notes.txt", "Plain Text", &TEXT),
            ("report.pdf", "PDF Document", &DEFAULT),
            ("Cargo.toml", "TOML", &DEFAULT),
            ("mystery.bin", "Document", &DEFAULT),
            ("noextension", "Document", &DEFAULT),
        ] {
            let t = file(name);
            assert_eq!(t.kind, kind, "{name}");
            assert!(same(t, glyph), "{name}");
        }
    }

    #[test]
    fn file_names_beat_extensions_case_insensitively() {
        assert_eq!(file("package.json").kind, "npm Package");
        assert!(same(file("PACKAGE.JSON"), &NPM));
        assert_eq!(file("other.json").kind, "JSON");
        assert_eq!(file("Dockerfile").kind, "Dockerfile");
        assert!(same(file(".gitignore"), &GIT));
    }

    #[test]
    fn longest_dotted_suffix_wins() {
        assert_eq!(file("app.test.ts").kind, "TypeScript Test");
        assert_eq!(file("app.spec.tsx").kind, "TypeScript Test");
        assert_eq!(file("app.d.ts").kind, "TypeScript");
    }

    #[test]
    fn folders_symlinks_and_other_entries() {
        assert!(std::ptr::eq(classify("app.ts", Kind::Dir), &FOLDER_TYPE));
        assert!(std::ptr::eq(
            classify("app.ts", Kind::SymlinkDir),
            &FOLDER_TYPE
        ));
        assert!(same(classify("app.ts", Kind::Symlink), &TYPESCRIPT));
        assert!(std::ptr::eq(classify("sock", Kind::Other), &ITEM));
        let long = "a".repeat(300) + ".rs";
        assert!(std::ptr::eq(file(&long), &DOCUMENT));
        assert!(same(file("ünïcode.rs"), &RUST));
    }

    #[test]
    fn tints_follow_the_pierre_palette() {
        assert_eq!(file("main.rs").glyph.tint(true), Color::srgb(0xffa359));
        assert_eq!(file("main.rs").glyph.tint(false), Color::srgb(0xd47628));
        assert_eq!(file("x.bin").glyph.tint(true), Color::srgb(0xadadb1));
    }

    #[test]
    fn every_glyph_has_a_16px_viewbox() {
        for (_, t) in BY_NAME.iter().chain(BY_EXTENSION) {
            assert_eq!(
                t.glyph.icon.view_box(),
                Some([0.0, 0.0, 16.0, 16.0]),
                "{}",
                t.glyph.icon.name
            );
        }
        assert_eq!(FOLDER.icon.view_box(), Some([0.0, 0.0, 16.0, 16.0]));
    }
}
