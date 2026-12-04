//! Knowledge base: what makes a folder a *project*, and which folders inside a
//! project are safely *regeneratable*.
//!
//! Safety model for artifacts: a folder name alone is never enough.
//!  * **name rules** need a marker next to the folder (`target/` only counts as
//!    a Rust build dir when `Cargo.toml` sits beside it).
//!  * **content rules** match any folder whose own contents prove what it is
//!    (`pyvenv.cfg` = virtualenv, `CMakeCache.txt` = CMake build tree) and
//!    never fire on a folder that is itself a project root. Only that exact
//!    tree is removed, never its parent, so hand-written files next to it survive.

use crate::fsx::Listing;
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    /// Installed dependencies (node_modules, venvs, vendor, Pods…)
    Deps,
    /// Compiler / bundler output (target, dist, bin/obj, Unity Library…)
    Build,
    /// Tool caches (__pycache__, .pytest_cache, .gradle, .turbo…)
    Cache,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Deps => "deps",
            Category::Build => "build",
            Category::Cache => "cache",
        }
    }
}

#[derive(Debug)]
pub struct Rule {
    /// Folder name (case-insensitive). Trailing `*` = prefix. `"*"` = content rule.
    pub dir: &'static str,
    pub category: Category,
    pub eco: &'static str,
    /// Name rules: at least one of these must exist next to the folder.
    pub parent_any: &'static [&'static str],
    /// Name rules: all of these must exist next to the folder.
    pub parent_all: &'static [&'static str],
    /// Content rules: at least one of these must exist inside the folder…
    pub inside_any: &'static [&'static str],
    /// …and none of these (guards against in-source builds / project roots).
    pub inside_none: &'static [&'static str],
    /// Content rules: a strict structural check of the folder (see `verify_*`).
    pub verify: Option<fn(&Listing, &Path) -> bool>,
    /// How to get it back.
    pub regen: &'static str,
}

impl Rule {
    pub fn is_content_rule(&self) -> bool {
        self.dir == "*"
    }
    pub fn matches_name(&self, name: &str) -> bool {
        match self.dir.strip_suffix('*') {
            Some("") => false,
            Some(prefix) => {
                name.len() > prefix.len()
                    && name.is_char_boundary(prefix.len())
                    && crate::fsx::name_eq(&name[..prefix.len()], prefix)
            }
            None => crate::fsx::name_eq(name, self.dir),
        }
    }
}

const NODE: &[&str] = &["package.json"];
const DOTNET: &[&str] = &["*.csproj", "*.fsproj", "*.vbproj"];
const GRADLE: &[&str] = &[
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];
const PY: &[&str] = &["pyproject.toml", "setup.py", "setup.cfg"];
const UNITY: &[&str] = &["Assets/", "ProjectSettings/"];
const VCPKG: &[&str] = &[".vcpkg-root"];
/// Anything that clearly marks a project root.
const ANY_PROJECT: &[&str] = &[
    ".git",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "go.mod",
    "CMakeLists.txt",
    "*.sln",
    "*.csproj",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "*.uproject",
    "project.godot",
    "composer.json",
    "Gemfile",
    "mix.exs",
    "pubspec.yaml",
    "build.zig",
];
/// Content rules never fire on a folder that is itself a project root.
const NOT_A_ROOT: &[&str] = &[
    "CMakeLists.txt",
    "Cargo.toml",
    "package.json",
    "pyproject.toml",
    "setup.py",
    ".git",
];

macro_rules! rule {
    (content $cat:ident, $eco:expr, inside = $inside:expr, verify = $verify:expr, $regen:expr) => {
        Rule {
            dir: "*",
            category: Category::$cat,
            eco: $eco,
            parent_any: &[],
            parent_all: &[],
            inside_any: $inside,
            inside_none: NOT_A_ROOT,
            verify: Some($verify),
            regen: $regen,
        }
    };
    ($dir:expr, $cat:ident, $eco:expr, all = $all:expr, $regen:expr) => {
        Rule {
            dir: $dir,
            category: Category::$cat,
            eco: $eco,
            parent_any: &[],
            parent_all: $all,
            inside_any: &[],
            inside_none: &[],
            verify: None,
            regen: $regen,
        }
    };
    ($dir:expr, $cat:ident, $eco:expr, $any:expr, $regen:expr) => {
        Rule {
            dir: $dir,
            category: Category::$cat,
            eco: $eco,
            parent_any: $any,
            parent_all: &[],
            inside_any: &[],
            inside_none: &[],
            verify: None,
            regen: $regen,
        }
    };
}

pub static RULES: &[Rule] = &[
    // ── content rules (any folder name) ──────────────────────────────────
    rule!(content Deps, "Python venv", inside = &["pyvenv.cfg"], verify = verify_venv, "python -m venv + pip install"),
    rule!(content Build, "CMake", inside = &["CMakeCache.txt"], verify = verify_cmake, "cmake --preset / cmake -B"),
    // ── dependencies ─────────────────────────────────────────────────────
    rule!("node_modules", Deps, "Node", NODE, "npm/pnpm/yarn install"),
    rule!("__pypackages__", Deps, "Python", PY, "pdm install"),
    rule!(
        "vendor",
        Deps,
        "PHP",
        &["composer.json"],
        "composer install"
    ),
    rule!("Pods", Deps, "CocoaPods", &["Podfile"], "pod install"),
    rule!(
        ".dart_tool",
        Deps,
        "Dart",
        &["pubspec.yaml"],
        "dart pub get"
    ),
    rule!("elm-stuff", Deps, "Elm", &["elm.json"], "elm make"),
    rule!(
        "bower_components",
        Deps,
        "Bower",
        &["bower.json"],
        "bower install"
    ),
    rule!("deps", Deps, "Elixir", &["mix.exs"], "mix deps.get"),
    rule!(".terraform", Deps, "Terraform", &["*.tf"], "terraform init"),
    rule!(
        "vcpkg_installed",
        Deps,
        "vcpkg",
        &["vcpkg.json"],
        "vcpkg install"
    ),
    rule!("installed", Deps, "vcpkg", VCPKG, "vcpkg install"),
    // ── build output ─────────────────────────────────────────────────────
    rule!("target", Build, "Rust", &["Cargo.toml"], "cargo build"),
    rule!("target", Build, "Maven", &["pom.xml"], "mvn package"),
    rule!("target", Build, "Scala", &["build.sbt"], "sbt compile"),
    rule!("bin", Build, ".NET", DOTNET, "dotnet build"),
    rule!("obj", Build, ".NET", DOTNET, "dotnet build"),
    rule!("build", Build, "Gradle", GRADLE, "gradle build"),
    rule!(
        "cmake-build-*",
        Build,
        "CMake",
        &["CMakeLists.txt"],
        "reload CMake project"
    ),
    rule!(
        "build",
        Build,
        "Flutter",
        &["pubspec.yaml"],
        "flutter build"
    ),
    rule!("dist", Build, "Node", NODE, "npm run build"),
    rule!(".next", Build, "Next.js", NODE, "next build"),
    rule!(".nuxt", Build, "Nuxt", NODE, "nuxt build"),
    rule!(".output", Build, "Nuxt", NODE, "nuxt build"),
    rule!(".svelte-kit", Build, "SvelteKit", NODE, "vite build"),
    rule!(".docusaurus", Build, "Docusaurus", NODE, "docusaurus build"),
    rule!(
        "storybook-static",
        Build,
        "Storybook",
        NODE,
        "build-storybook"
    ),
    rule!("dist", Build, "Python", PY, "python -m build"),
    rule!("_build", Build, "Elixir", &["mix.exs"], "mix compile"),
    rule!("_build", Build, "OCaml", &["dune-project"], "dune build"),
    rule!(
        "dist-newstyle",
        Build,
        "Haskell",
        &["*.cabal", "cabal.project"],
        "cabal build"
    ),
    rule!(
        ".stack-work",
        Build,
        "Haskell",
        &["stack.yaml"],
        "stack build"
    ),
    rule!("zig-out", Build, "Zig", &["build.zig"], "zig build"),
    rule!(".build", Build, "Swift", &["Package.swift"], "swift build"),
    rule!(
        "Library",
        Build,
        "Unity",
        all = UNITY,
        "reopen in Unity (reimport)"
    ),
    rule!("Temp", Build, "Unity", all = UNITY, "reopen in Unity"),
    rule!("obj", Build, "Unity", all = UNITY, "reopen in Unity"),
    rule!(
        "Binaries",
        Build,
        "Unreal",
        &["*.uproject"],
        "rebuild in Unreal"
    ),
    rule!(
        "Intermediate",
        Build,
        "Unreal",
        &["*.uproject"],
        "regenerate project files"
    ),
    // ── caches ───────────────────────────────────────────────────────────
    rule!(
        "DerivedDataCache",
        Cache,
        "Unreal",
        &["*.uproject"],
        "rebuilt by the editor"
    ),
    rule!(
        ".godot",
        Cache,
        "Godot",
        &["project.godot"],
        "reopen in Godot"
    ),
    rule!(
        ".import",
        Cache,
        "Godot",
        &["project.godot"],
        "reopen in Godot"
    ),
    rule!(".zig-cache", Cache, "Zig", &["build.zig"], "zig build"),
    rule!("zig-cache", Cache, "Zig", &["build.zig"], "zig build"),
    rule!("buildtrees", Cache, "vcpkg", VCPKG, "vcpkg install"),
    rule!("packages", Cache, "vcpkg", VCPKG, "vcpkg install"),
    rule!("downloads", Cache, "vcpkg", VCPKG, "vcpkg install"),
    rule!("__pycache__", Cache, "Python", &[], "automatic"),
    rule!(".pytest_cache", Cache, "Python", &[], "automatic"),
    rule!(".mypy_cache", Cache, "Python", &[], "automatic"),
    rule!(".ruff_cache", Cache, "Python", &[], "automatic"),
    rule!(".hypothesis", Cache, "Python", &[], "automatic"),
    rule!(
        ".tox",
        Cache,
        "Python",
        &["tox.ini", "pyproject.toml"],
        "tox"
    ),
    rule!(".nox", Cache, "Python", &["noxfile.py"], "nox"),
    rule!(".gradle", Cache, "Gradle", GRADLE, "automatic"),
    rule!(".angular", Cache, "Angular", &["angular.json"], "automatic"),
    rule!(".parcel-cache", Cache, "Parcel", NODE, "automatic"),
    rule!(".turbo", Cache, "Turborepo", NODE, "automatic"),
    rule!(".nyc_output", Cache, "Node", NODE, "npm test"),
    rule!("coverage", Cache, "Node", NODE, "npm test"),
    rule!(".sass-cache", Cache, "Sass", &[], "automatic"),
    rule!(
        ".cache",
        Cache,
        "Tool cache",
        ANY_PROJECT,
        "rebuilt on demand"
    ),
];

/// Cheap pre-filter: could `name` match a *name* rule?
pub fn maybe_artifact(name: &str) -> bool {
    RULES.iter().any(|r| r.matches_name(name))
}

/// Name rule: does sub-folder `name` of a folder with listing `parent` match?
pub fn match_name(name: &str, parent: &Listing) -> Option<&'static Rule> {
    RULES.iter().filter(|r| r.matches_name(name)).find(|r| {
        (r.parent_any.is_empty() || parent.has_any(r.parent_any))
            && (r.parent_all.is_empty() || parent.has_all(r.parent_all))
    })
}

/// Content rule: does the folder at `path` (with listing `own`) prove it is a
/// pure, regeneratable artifact? Cheap marker check first, strict verify second.
pub fn match_content(own: &Listing, path: &Path) -> Option<&'static Rule> {
    RULES.iter().filter(|r| r.is_content_rule()).find(|r| {
        own.has_any(r.inside_any)
            && !own.has_any(r.inside_none)
            && r.verify.is_none_or(|v| v(own, path))
    })
}

/// A venv folder must contain *only* what `python -m venv` / `virtualenv` / `uv`
/// create. Anything else (e.g. a `my_tool.py` because someone ran
/// `python -m venv .` inside a source folder) means: not ours to delete.
fn verify_venv(own: &Listing, _path: &Path) -> bool {
    const ALLOWED: &[&str] = &[
        "pyvenv.cfg",
        "Lib",
        "lib",
        "lib64",
        "Scripts",
        "bin",
        "Include",
        "include",
        "share",
        "etc",
        ".gitignore",
        "CACHEDIR.TAG",
        ".lock",
        "pip-selfcheck.json",
    ];
    let only_venv = own
        .entries
        .iter()
        .all(|e| ALLOWED.iter().any(|a| a.eq_ignore_ascii_case(e.name_str())));
    only_venv && own.has_any(&["Lib/", "lib/"]) && own.has_any(&["Scripts/", "bin/"])
}

/// A CMake *build* tree: has `CMakeFiles/`, no hand-written sources at its top
/// level, and its cache says the source tree lives somewhere else (so an
/// in-source build or `cmake ..` run inside a source folder never matches).
fn verify_cmake(own: &Listing, path: &Path) -> bool {
    const SOURCES: &[&str] = &[
        "*.c", "*.cc", "*.cpp", "*.cxx", "*.rs", "*.py", "*.go", "*.java", "*.cs", "*.js", "*.ts",
        "*.swift", "*.kt", "*.m", "*.mm", "*.zig",
    ];
    if !own.has("CMakeFiles/") || own.has_any(SOURCES) {
        return false;
    }
    let Ok(cache) = std::fs::read_to_string(path.join("CMakeCache.txt")) else {
        return false;
    };
    let Some(home) = cache
        .lines()
        .find_map(|l| l.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))
    else {
        return false;
    };
    let canon = |p: &str| {
        let s = p
            .trim()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_string();
        if cfg!(target_os = "linux") {
            s
        } else {
            s.to_lowercase()
        }
    };
    let src = canon(home);
    let me = canon(&crate::config::normalize(path).to_string_lossy());
    // Source must be elsewhere and not inside this build folder.
    !src.is_empty() && src != me && !src.starts_with(&format!("{me}/"))
}

// ── project detection ───────────────────────────────────────────────────

pub struct ProjectMarker {
    pub label: &'static str,
    pub any: &'static [&'static str],
    pub all: &'static [&'static str],
}

macro_rules! pm {
    ($label:expr, all = $all:expr) => {
        ProjectMarker {
            label: $label,
            any: &[],
            all: $all,
        }
    };
    ($label:expr, $any:expr) => {
        ProjectMarker {
            label: $label,
            any: $any,
            all: &[],
        }
    };
}

pub static PROJECT_MARKERS: &[ProjectMarker] = &[
    pm!("Unity", all = UNITY),
    pm!("Unreal", &["*.uproject"]),
    pm!("Godot", &["project.godot"]),
    pm!("Rust", &["Cargo.toml"]),
    pm!("TypeScript", &["tsconfig.json"]),
    pm!("Node", &["package.json"]),
    pm!("Deno", &["deno.json", "deno.jsonc"]),
    pm!(
        "Python",
        &["pyproject.toml", "setup.py", "requirements.txt", "Pipfile"]
    ),
    pm!("Go", &["go.mod"]),
    pm!(
        ".NET",
        &["*.sln", "*.slnx", "*.csproj", "*.fsproj", "*.vbproj"]
    ),
    pm!("Java", &["pom.xml", "build.gradle", "build.gradle.kts"]),
    pm!("Scala", &["build.sbt"]),
    pm!("C/C++", &["CMakeLists.txt", "meson.build", "*.vcxproj"]),
    pm!("PHP", &["composer.json"]),
    pm!("Ruby", &["Gemfile"]),
    pm!("Elixir", &["mix.exs"]),
    pm!("Dart", &["pubspec.yaml"]),
    pm!("Swift", &["Package.swift", "*.xcodeproj", "*.xcworkspace"]),
    pm!("Zig", &["build.zig"]),
    pm!("Haskell", &["stack.yaml", "*.cabal"]),
    pm!("Make", &["Makefile"]),
];

/// Returns the detected project kinds for a directory listing, or None if
/// it isn't a project. `.git` alone qualifies (as "Git").
pub fn detect_project(listing: &Listing) -> Option<Vec<&'static str>> {
    let mut kinds: Vec<&'static str> = PROJECT_MARKERS
        .iter()
        .filter(|m| {
            (!m.any.is_empty() && listing.has_any(m.any))
                || (!m.all.is_empty() && listing.has_all(m.all))
        })
        .map(|m| m.label)
        .collect();
    // TypeScript implies Node – keep the more specific label only.
    if kinds.contains(&"TypeScript") {
        kinds.retain(|k| *k != "Node");
    }
    // Make is only interesting when nothing better was found.
    if kinds.len() > 1 {
        kinds.retain(|k| *k != "Make");
    }
    if kinds.is_empty() {
        if listing.has(".git") {
            kinds.push("Git");
        } else {
            return None;
        }
    }
    Some(kinds)
}

/// Folder names never descended into while *searching* for projects.
pub fn skip_while_searching(name: &str, parent_is_home: bool) -> bool {
    if name.starts_with('.') || name.starts_with('$') {
        return true;
    }
    const ALWAYS: &[&str] = &[
        "node_modules",
        "__pycache__",
        "site-packages",
        "System Volume Information",
        "Windows",
        "Program Files",
        "Program Files (x86)",
        "ProgramData",
        "steamapps",
        "Steam",
    ];
    // Typical heavy, never-a-project folders directly under a home directory.
    const HOME_LEVEL: &[&str] = &[
        "AppData",
        "Library",
        "Applications",
        "Music",
        "Pictures",
        "Videos",
        "Movies",
        "scoop",
        "go",
        "snap",
        "miniconda3",
        "anaconda3",
    ];
    ALWAYS.iter().any(|n| n.eq_ignore_ascii_case(name))
        || (parent_is_home && HOME_LEVEL.iter().any(|n| n.eq_ignore_ascii_case(name)))
}

/// Languages tokei knows that are data / docs / config rather than code.
pub fn is_non_code_language(name: &str) -> bool {
    const NON_CODE: &[&str] = &[
        "JSON",
        "YAML",
        "TOML",
        "XML",
        "INI",
        "Plain Text",
        "SVG",
        "Markdown",
        "MDX",
        "ReStructuredText",
        "AsciiDoc",
        "Org",
        "HEX",
        "Intel HEX",
        "MSBuild",
        "Visual Studio Project",
        "Visual Studio Solution",
        "NuGet Config",
        ".NET Resource",
        "Xcode Config",
        "Godot TextScene",
        "Unreal Project",
        "Unreal Plugin",
        "Unreal Markdown",
        "PO File",
        "hledger",
        "FEN",
        "Json5",
        "JSON5",
        "Jupyter Notebooks",
        "TeX",
        "Autoconf",
        "License",
        "CSV",
    ];
    NON_CODE.iter().any(|n| n.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsx::{Entry, Kind};

    fn e(name: &str, kind: Kind) -> Entry {
        Entry {
            name: name.into(),
            kind,
            size: 0,
            mtime: 0,
            cloud: false,
        }
    }
    fn f(name: &str) -> Entry {
        e(name, Kind::File)
    }

    #[test]
    fn target_needs_cargo_toml() {
        let with = [f("Cargo.toml"), e("target", Kind::Dir)];
        let without = [f("README.md"), e("target", Kind::Dir)];
        assert!(match_name("target", &Listing::new(&with)).is_some());
        assert!(match_name("target", &Listing::new(&without)).is_none());
    }

    fn d(name: &str) -> Entry {
        e(name, Kind::Dir)
    }

    #[test]
    fn venv_must_be_pure() {
        let p = Path::new("/nonexistent");
        let venv = [f("pyvenv.cfg"), d("Lib"), d("Scripts"), d("Include")];
        assert_eq!(
            match_content(&Listing::new(&venv), p).unwrap().eco,
            "Python venv"
        );
        // `python -m venv .` inside a source folder: hand-written code next to it.
        let mixed = [f("pyvenv.cfg"), d("Lib"), d("Scripts"), f("my_tool.py")];
        assert!(match_content(&Listing::new(&mixed), p).is_none());
        // marker alone, no venv structure
        assert!(match_content(&Listing::new(&[f("pyvenv.cfg")]), p).is_none());
        assert!(match_content(&Listing::new(&[f("notes.txt")]), p).is_none());
    }

    #[test]
    fn cmake_build_tree_must_be_out_of_source() {
        let tmp = std::env::temp_dir().join(format!("rscan-test-{}", std::process::id()));
        let build = tmp.join("build");
        std::fs::create_dir_all(build.join("CMakeFiles")).unwrap();
        let src = tmp.to_string_lossy().replace('\\', "/");
        let write = |home: &str| {
            std::fs::write(
                build.join("CMakeCache.txt"),
                format!("CMAKE_HOME_DIRECTORY:INTERNAL={home}\n"),
            )
            .unwrap()
        };
        let listing = [f("CMakeCache.txt"), d("CMakeFiles"), f("build.ninja")];
        write(&src);
        assert_eq!(
            match_content(&Listing::new(&listing), &build).unwrap().eco,
            "CMake"
        );
        // cache says the *source* is this very folder → in-source build, keep it.
        write(&build.to_string_lossy());
        assert!(match_content(&Listing::new(&listing), &build).is_none());
        // hand-written sources at the top level → keep it.
        write(&src);
        let with_src = [f("CMakeCache.txt"), d("CMakeFiles"), f("main.cpp")];
        assert!(match_content(&Listing::new(&with_src), &build).is_none());
        // project root (in-source) → never.
        let root = [f("CMakeCache.txt"), d("CMakeFiles"), f("CMakeLists.txt")];
        assert!(match_content(&Listing::new(&root), &build).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dotnet_glob_prefix_and_case() {
        let p = [f("App.csproj")];
        assert_eq!(match_name("bin", &Listing::new(&p)).unwrap().eco, ".NET");
        // Case-insensitive where the filesystem is; exact on Linux.
        assert_eq!(
            match_name("Bin", &Listing::new(&p)).is_some(),
            !cfg!(target_os = "linux")
        );
        let c = [f("CMakeLists.txt")];
        assert!(match_name("cmake-build-debug", &Listing::new(&c)).is_some());
        assert!(match_name("cmake-build-", &Listing::new(&c)).is_none());
    }

    #[test]
    fn unity_requires_both_dirs() {
        let ok = [e("Assets", Kind::Dir), e("ProjectSettings", Kind::Dir)];
        let bad = [e("Assets", Kind::Dir), f("ProjectSettings")];
        assert!(match_name("Library", &Listing::new(&ok)).is_some());
        assert!(match_name("Library", &Listing::new(&bad)).is_none());
    }

    #[test]
    fn generic_cache_needs_project() {
        assert!(match_name(".cache", &Listing::new(&[e(".git", Kind::Dir)])).is_some());
        assert!(match_name(".cache", &Listing::new(&[f("photo.jpg")])).is_none());
    }

    #[test]
    fn project_detection() {
        let ts = [f("package.json"), f("tsconfig.json")];
        assert_eq!(
            detect_project(&Listing::new(&ts)).unwrap(),
            vec!["TypeScript"]
        );
        let git = [e(".git", Kind::Dir)];
        assert_eq!(detect_project(&Listing::new(&git)).unwrap(), vec!["Git"]);
        assert!(detect_project(&Listing::new(&[f("photo.jpg")])).is_none());
    }
}
