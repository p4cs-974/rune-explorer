//! Installs and updates the Blood Tools in the app's own folder (ADR 0001): the formula in
//! `anomalyco/tap` names a build by its sha256; a new one is downloaded, checked, tried, then
//! swapped in atomically. Nothing here runs, and no network request is made, unless the user
//! turned the Blood Tools on. Homebrew's copies and PATH are never looked at.
//!
//! In the folder, `bfd` is a symlink to `bfd-<sha256>`: renaming a new link over it is the swap.

use std::ffi::c_void;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// The installed binaries, ready to run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tools {
    pub bfd: PathBuf,
    pub bgrep: PathBuf,
}

/// The sha256 of each tool's build: what the tap offers, or what is installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Builds {
    pub bfd: String,
    pub bgrep: String,
}

const FOLDER: &str = "Library/Application Support/Rune Explorer/bin";
const TAP: &str = "https://raw.githubusercontent.com/anomalyco/homebrew-tap/HEAD";
/// Where a formula may send the download.
const DOWNLOADS: [&str; 2] = ["https://anoma.ly/", "https://github.com/"];
const MAX_DOWNLOAD: &str = "100000000";
const NEEDLE: &str = "rune-explorer-smoke-test";

/// A tool, with the arguments of its smoke test: those `search::blood` uses, so that a build
/// without one of them isn't installed.
struct Tool {
    name: &'static str,
    smoke_test: &'static [&'static str],
}

const BFD: Tool = Tool {
    name: "bfd",
    smoke_test: &[
        "-I", "-i", "-H", "-c", "never", "-0", "--show-errors", "-E", "/none", "--", NEEDLE, ".",
    ],
};
const BGREP: Tool = Tool {
    name: "bgrep",
    smoke_test: &[
        "--no-config", "--no-ignore", "-i", "--json", "-m", "1", "--hidden", "--glob", "!/none",
        "--", NEEDLE, ".",
    ],
};

/// Gets a URL's contents.
type Fetch<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, String>;

pub fn folder() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("/"), PathBuf::from).join(FOLDER)
}

/// The tools in `folder`, if both are there.
pub fn installed(folder: &Path) -> Option<(Tools, Builds)> {
    let tools = Tools { bfd: folder.join(BFD.name), bgrep: folder.join(BGREP.name) };
    let builds = Builds { bfd: installed_build(folder, &BFD)?, bgrep: installed_build(folder, &BGREP)? };
    Some((tools, builds))
}

/// What the tools in `folder` call themselves: "bfd 0.1.5, bgrep 0.1.9". It runs them, so call it
/// off the UI thread.
pub fn version(folder: &Path) -> Option<String> {
    let (tools, _) = installed(folder)?;
    let of = |tool: &Path| {
        let output = Command::new(tool).arg("--version").env_clear().stdin(Stdio::null()).output().ok()?;
        Some(String::from_utf8_lossy(&output.stdout).lines().next()?.trim().to_string())
    };
    Some(format!("{}, {}", of(&tools.bfd)?, of(&tools.bgrep)?))
}

/// What the tap offers now. Makes network requests; call it off the UI thread.
pub fn latest() -> Result<Builds, String> {
    latest_with(&curl)
}

/// Brings `folder` up to what the tap offers and returns what is installed then. A tool that
/// fails a step keeps its old build, and the error says which step. Makes network requests.
pub fn update(folder: &Path) -> Result<Builds, String> {
    update_with(folder, &curl)
}

fn latest_with(fetch: Fetch) -> Result<Builds, String> {
    Ok(Builds { bfd: formula(&BFD, fetch)?.sha256, bgrep: formula(&BGREP, fetch)?.sha256 })
}

fn update_with(folder: &Path, fetch: Fetch) -> Result<Builds, String> {
    if !cfg!(target_arch = "aarch64") {
        return Err("They need Apple silicon.".to_string());
    }
    let lock = fs::create_dir_all(folder).and_then(|()| File::create(folder.join(".lock")));
    // Another window's or another copy of the app's update finishes first. Dropping it unlocks.
    let _lock = lock
        .and_then(|lock| lock.lock().map(|()| lock))
        .map_err(|err| format!("Their folder can’t be written: {err}."))?;
    let failed: Vec<String> = [BFD, BGREP]
        .iter()
        .filter_map(|tool| {
            let err = update_tool(folder, tool, fetch).err()?;
            Some(format!("{}: {err}.", tool.name))
        })
        .collect();
    if !failed.is_empty() {
        return Err(failed.join(" "));
    }
    installed(folder)
        .map(|(_, builds)| builds)
        .ok_or_else(|| "They disappeared again.".to_string())
}

fn update_tool(folder: &Path, tool: &Tool, fetch: Fetch) -> Result<(), String> {
    let formula = formula(tool, fetch)?;
    if installed_build(folder, tool).as_ref() == Some(&formula.sha256) {
        return Ok(());
    }
    let archive = fetch(&formula.url)?;
    if sha256(&archive) != formula.sha256 {
        return Err("the download doesn’t match the checksum in the formula".to_string());
    }
    let staging = folder.join(".staging");
    let build = format!("{}-{}", tool.name, formula.sha256);
    let installed = try_build(&staging, tool, &archive).and_then(|binary| {
        swap_in(folder, tool, &binary, &build)
            .map_err(|err| format!("the new build couldn’t be put in place: {err}"))
    });
    let _ = fs::remove_dir_all(&staging);
    installed
}

/// Unpacks `tool` from `archive` into `staging` and tries it. Returns where it is.
fn try_build(staging: &Path, tool: &Tool, archive: &[u8]) -> Result<PathBuf, String> {
    let (tar, binary) = (staging.join("archive.tar.gz"), staging.join(tool.name));
    let sample = staging.join("sample");
    let unpacked = (|| {
        // An update that was cut off may have left one.
        let _ = fs::remove_dir_all(staging);
        fs::create_dir_all(&sample)?;
        fs::write(sample.join(NEEDLE), NEEDLE)?;
        fs::write(&tar, archive)?;
        // Only the binary's bytes, and only to where they belong, whatever else is in there.
        let unpack = Command::new("/usr/bin/tar")
            .env_clear()
            .args(["-xzOf".as_ref(), tar.as_os_str(), tool.name.as_ref()])
            .stdin(Stdio::null())
            .stdout(File::create(&binary)?)
            .stderr(Stdio::null())
            .status()?;
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755))?;
        Ok::<bool, io::Error>(unpack.success() && fs::metadata(&binary)?.len() > 0)
    })();
    match unpacked {
        Ok(true) => {}
        Ok(false) => return Err(format!("the archive holds no {}", tool.name)),
        Err(err) => return Err(format!("the archive couldn’t be unpacked: {err}")),
    }
    smoke_test(&binary, tool, &sample).map_err(|err| format!("the new build {err}"))?;
    Ok(binary)
}

fn smoke_test(binary: &Path, tool: &Tool, sample: &Path) -> Result<(), String> {
    let mut command = Command::new(binary);
    command
        .args(tool.smoke_test)
        .current_dir(sample)
        .env_clear()
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().map_err(|err| format!("doesn’t start: {err}"))?;
    let group = child.id() as i32;
    let (done, output) = mpsc::channel();
    std::thread::spawn(move || done.send(child.wait_with_output()));
    let output = match output.recv_timeout(Duration::from_secs(5)) {
        Ok(output) => output.map_err(|err| format!("couldn’t be tried: {err}"))?,
        Err(_) => {
            // SAFETY: it takes two numbers. The tool is still running, so the group is its own.
            unsafe { libc::kill(-group, libc::SIGKILL) };
            return Err("took too long to find a file".to_string());
        }
    };
    if output.status.success() && String::from_utf8_lossy(&output.stdout).contains(NEEDLE) {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&output.stderr);
    let why = why.lines().next().unwrap_or("it printed no error");
    Err(format!("failed its test search: {why}"))
}

fn swap_in(folder: &Path, tool: &Tool, binary: &Path, build: &str) -> io::Result<()> {
    fs::rename(binary, folder.join(build))?;
    let link = binary.with_extension("link");
    symlink(build, &link)?;
    fs::rename(&link, folder.join(tool.name))?;
    // A search that runs an older build keeps the file it has open.
    for item in fs::read_dir(folder)?.flatten() {
        let name = item.file_name();
        let name = name.to_string_lossy();
        if build_of(&name, tool).is_some() && name != build {
            let _ = fs::remove_file(item.path());
        }
    }
    Ok(())
}

/// The sha256 in a build's file name.
fn build_of<'a>(name: &'a str, tool: &Tool) -> Option<&'a str> {
    name.strip_prefix(tool.name)?.strip_prefix('-').filter(|sha| is_sha256(sha))
}

fn installed_build(folder: &Path, tool: &Tool) -> Option<String> {
    let build = fs::read_link(folder.join(tool.name)).ok()?;
    let sha = build_of(build.to_str()?, tool)?.to_string();
    let md = fs::symlink_metadata(folder.join(&build)).ok()?;
    (md.is_file() && md.permissions().mode() & 0o100 != 0).then_some(sha)
}

struct Formula {
    url: String,
    sha256: String,
}

fn formula(tool: &Tool, fetch: Fetch) -> Result<Formula, String> {
    let text = fetch(&format!("{TAP}/{}.rb", tool.name))?;
    parse_formula(&String::from_utf8_lossy(&text))
        .ok_or_else(|| "the formula isn’t one this app understands".to_string())
}

/// The `url` and `sha256` in the `on_arm` block of `on_macos`.
fn parse_formula(text: &str) -> Option<Formula> {
    let mac = text.split_once("on_macos do")?.1;
    let mac = mac.split_once("on_linux do").map_or(mac, |(mac, _)| mac);
    let arm = mac.split_once("on_arm do")?.1;
    let mut lines = arm.lines().map(str::trim).take_while(|line| *line != "end");
    let mut value = |key: &str| {
        let quoted = lines.find_map(|line| line.strip_prefix(key))?;
        Some(quoted.trim().strip_prefix('"')?.strip_suffix('"')?.to_string())
    };
    let formula = Formula { url: value("url ")?, sha256: value("sha256 ")? };
    let allowed = DOWNLOADS.iter().any(|host| formula.url.starts_with(host));
    (allowed && is_sha256(&formula.sha256)).then_some(formula)
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn curl(url: &str) -> Result<Vec<u8>, String> {
    let output = Command::new("/usr/bin/curl")
        // Not the user's ~/.curlrc.
        .arg("-q")
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--connect-timeout", "10", "--max-time", "120", "--max-filesize", MAX_DOWNLOAD])
        .arg(url)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("the download failed: {err}"))?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(format!("the download failed: {}", why.trim()));
    }
    Ok(output.stdout)
}

fn sha256(data: &[u8]) -> String {
    unsafe extern "C" {
        // <CommonCrypto/CommonDigest.h>, in libSystem.
        fn CC_SHA256(data: *const c_void, len: u32, digest: *mut u8) -> *mut u8;
    }
    let mut digest = [0; 32];
    // SAFETY: it reads `len` bytes, far fewer than 4 GB (`MAX_DOWNLOAD`), and writes 32.
    unsafe { CC_SHA256(data.as_ptr().cast(), data.len() as u32, digest.as_mut_ptr()) };
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::Instant;

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> io::Result<TempDir> {
            let path = Path::new("/tmp").join(format!("{name}-{}", unique_token()));
            fs::create_dir(&path)?;
            Ok(TempDir { path })
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn unique_token() -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
    }

    const REAL_BFD_FORMULA: &str = r##"class Bfd < Formula
  desc "Drop-in parallel fd file finder written in safe Blood"
  homepage "https://blood-lang.org/bfd"
  version "0.1.5"
  license "MIT"

  on_macos do
    depends_on arch: :arm64

    on_arm do
      url "https://anoma.ly/release/bfd/files/f9a70153ac93bd2ad71ae68bff830117fbd78c62e0a64cb697902459f2bd5ac7/bfd-0.1.5-macos-arm64.tar.gz"
      sha256 "f9a70153ac93bd2ad71ae68bff830117fbd78c62e0a64cb697902459f2bd5ac7"
    end
    # Intel Macs are refused by depends_on above; this URL only lets brew load the formula there.
    on_intel do
      url "https://anoma.ly/release/bfd/files/f9a70153ac93bd2ad71ae68bff830117fbd78c62e0a64cb697902459f2bd5ac7/bfd-0.1.5-macos-arm64.tar.gz"
      sha256 "f9a70153ac93bd2ad71ae68bff830117fbd78c62e0a64cb697902459f2bd5ac7"
    end
  end

  on_linux do
    on_arm do
      url "https://anoma.ly/release/bfd/files/99146f3c0df48f9dab98eb3eb916d80a097b4d121a2afd2196fccd64c022040d/bfd-0.1.5-linux-arm64.tar.gz"
      sha256 "99146f3c0df48f9dab98eb3eb916d80a097b4d121a2afd2196fccd64c022040d"
    end
    on_intel do
      if Hardware::CPU.avx2?
        url "https://anoma.ly/release/bfd/files/f24678737810d733349fb859d10bc9365d0c903a0b89f4a674df3fc1b7a86306d/bfd-0.1.5-linux-x64.tar.gz"
        sha256 "24678737810d733349fb859d10bc9365d0c903a0b89f4a674df3fc1b7a86306d"
      else
        url "https://anoma.ly/release/bfd/files/f53ac8f69e20baee2298f77331cf1f13ba5caaffb278b3732c4d122155bfc7bb/bfd-0.1.5-linux-x64-baseline.tar.gz"
        sha256 "f53ac8f69e20baee2298f77331cf1f13ba5caaffb278b3732c4d122155bfc7bb"
      end
    end
  end

  def install
    bin.install "bfd"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/bfd --version")
  end
end
"##;

    const REAL_BGREP_FORMULA: &str = r##"class Bgrep < Formula
  desc "Drop-in ripgrep replacement written in safe Blood"
  homepage "https://blood-lang.org/bgrep"
  version "0.1.9"
  license "MIT"

  on_macos do
    depends_on arch: :arm64

    on_arm do
      url "https://anoma.ly/release/bgrep/files/dee688d0274f37107aac96eafc5f37cba7df2dbac00aa06e11bc685c518c37d1/bgrep-0.1.9-macos-arm64.tar.gz"
      sha256 "dee688d0274f37107aac96eafc5f37cba7df2dbac00aa06e11bc685c518c37d1"
    end
    # Intel Macs are refused by depends_on above; this URL only lets brew load the formula there.
    on_intel do
      url "https://anoma.ly/release/bgrep/files/dee688d0274f37107aac96eafc5f37cba7df2dbac00aa06e11bc685c518c37d1/bgrep-0.1.9-macos-arm64.tar.gz"
      sha256 "dee688d0274f37107aac96eafc5f37cba7df2dbac00aa06e11bc685c518c37d1"
    end
  end

  on_linux do
    on_arm do
      url "https://anoma.ly/release/bgrep/files/ed2705dd278fcbf027e82de9860c0a25935fba0586cabb504ddf240d2f95bea4/bgrep-0.1.9-linux-arm64.tar.gz"
      sha256 "ed2705dd278fcbf027e82de9860c0a25935fba0586cabb504ddf240d2f95bea4"
    end
    on_intel do
      if Hardware::CPU.avx2?
        url "https://anoma.ly/release/bgrep/files/329abdc0d96467cb97d56cbfdc4f8c64dff051c97ae284deccbf1e81ac6d37fb/bgrep-0.1.9-linux-x64.tar.gz"
        sha256 "329abdc0d96467cb97d56cbfdc4f8c64dff051c97ae284deccbf1e81ac6d37fb"
      else
        url "https://anoma.ly/release/bgrep/files/5978cab207bc2549862cc77b6cad35e3d65152338894b054bedbbc08f52f4802/bgrep-0.1.9-linux-x64-baseline.tar.gz"
        sha256 "5978cab207bc2549862cc77b6cad35e3d65152338894b054bedbbc08f52f4802"
      end
    end
  end

  def install
    bin.install "bgrep"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/bgrep --version")
  end
end
"##;

    struct FakeNet {
        routes: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl FakeNet {
        fn new() -> FakeNet {
            FakeNet {
                routes: Mutex::new(HashMap::new()),
            }
        }

        fn put(&self, url: &str, data: Vec<u8>) {
            self.routes
                .lock()
                .unwrap()
                .insert(url.to_string(), data);
        }

        fn put_formula(&self, tool: &str, text: &str) {
            self.put(&format!("{TAP}/{tool}.rb"), text.as_bytes().to_vec());
        }

        fn put_archive(&self, url: &str, archive: &Path) {
            self.put(url, fs::read(archive).unwrap());
        }

        fn fetch(&self, url: &str) -> Result<Vec<u8>, String> {
            let routes = self.routes.lock().unwrap();
            routes.get(url).cloned().ok_or_else(|| format!("offline test has no route for {url}"))
        }

        fn publish(&self, tool: &str, archive: &Path, version: &str) -> String {
            let sha = sha256(&fs::read(&archive).unwrap());
            let url = archive_url(tool, &sha, version);
            self.put_archive(&url, archive);
            self.put_formula(tool, &formula_text(tool, &url, &sha));
            sha
        }

        fn publish_mismatch(&self, tool: &str, archive: &Path, version: &str) -> String {
            let claimed = "0".repeat(64);
            let url = archive_url(tool, &claimed, version);
            self.put_archive(&url, archive);
            self.put_formula(tool, &formula_text(tool, &url, &claimed));
            claimed
        }

        fn fetch_fn(&self) -> impl Fn(&str) -> Result<Vec<u8>, String> + '_ {
            |url| self.fetch(url)
        }
    }

    fn archive_url(tool: &str, sha: &str, version: &str) -> String {
        format!(
            "https://anoma.ly/release/{tool}/files/{sha}/{tool}-{version}-macos-arm64.tar.gz"
        )
    }

    fn formula_text(tool: &str, url: &str, sha: &str) -> String {
        let linux = "1".repeat(64);
        format!(
            r#"class Fake < Formula
  on_macos do
    on_arm do
      url "{url}"
      sha256 "{sha}"
    end
    on_intel do
      url "https://anoma.ly/release/{tool}/files/{linux}/{tool}-0.0.1-macos-arm64.tar.gz"
      sha256 "{linux}"
    end
  end
  on_linux do
    on_arm do
      url "https://anoma.ly/release/{tool}/files/{linux}/{tool}-0.0.1-linux-arm64.tar.gz"
      sha256 "{linux}"
    end
  end
end
"#
        )
    }

    /// A tool that finds the sample file and refuses a flag it doesn't have.
    fn tool_script(tool: &str, extra: &str) -> String {
        format!(
            "#!/bin/sh\n# {tool}\n{extra}\nfor arg; do\n  [ \"$arg\" = \"$MISSING\" ] && echo \"unknown option $arg\" >&2 && exit 2\n  [ \"$arg\" = --version ] && echo \"{tool} 1.0\" && exit 0\ndone\nls"
        )
    }

    fn write_script(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn make_archive(root: &Path, tool: &str, script: &str) -> PathBuf {
        let source = root.join(format!("source-{}", unique_token()));
        fs::create_dir_all(&source).unwrap();
        write_script(&source.join(tool), script);
        fs::write(source.join("LICENSE"), "MIT\n").unwrap();
        fs::write(source.join("README.md"), "readme\n").unwrap();
        fs::write(source.join("UNICODE-LICENSE.txt"), "unicode\n").unwrap();
        let archive = root.join(format!("{tool}-{}.tar.gz", unique_token()));
        let status = Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .args([tool, "LICENSE", "README.md", "UNICODE-LICENSE.txt"])
            .status()
            .unwrap();
        assert!(status.success());
        archive
    }

    fn make_symlink_archive(root: &Path, tool: &str) -> PathBuf {
        let source = root.join(format!("source-{}", unique_token()));
        fs::create_dir_all(&source).unwrap();
        symlink("/etc/passwd", source.join(tool)).unwrap();
        let archive = root.join(format!("{tool}-symlink-{}.tar.gz", unique_token()));
        let status = Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .arg(tool)
            .status()
            .unwrap();
        assert!(status.success());
        archive
    }

    fn make_traversal_archive(root: &Path, tool: &str, script: &str) -> PathBuf {
        let source = root.join(format!("source-{}", unique_token()));
        fs::create_dir_all(&source).unwrap();
        write_script(&source.join(tool), script);
        fs::write(source.join("evil"), "evil\n").unwrap();
        let archive = root.join(format!("{tool}-traversal-{}.tar.gz", unique_token()));
        let status = Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(&source)
            .arg("-s")
            .arg(",^evil$,../evil,")
            .args([tool, "evil"])
            .status()
            .unwrap();
        assert!(status.success());
        archive
    }

    fn fixture() -> (TempDir, PathBuf) {
        let dir = TempDir::new("rex-v04-blood-test").unwrap();
        let bin = dir.path.join("bin");
        (dir, bin)
    }

    fn install_pair(net: &FakeNet, bin: &Path, script_version: &str) -> (Builds, Builds) {
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let bfd_archive = make_archive(&root.path, "bfd", &tool_script("bfd", ""));
        let bgrep_archive = make_archive(&root.path, "bgrep", &tool_script("bgrep", ""));
        let bfd = net.publish("bfd", &bfd_archive, script_version);
        let bgrep = net.publish("bgrep", &bgrep_archive, script_version);
        let fetch = net.fetch_fn();
        let builds = update_with(bin, &fetch).unwrap();
        (builds, Builds { bfd, bgrep })
    }

    fn staging_entries(folder: &Path) -> Vec<String> {
        fs::read_dir(folder)
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|name| name.starts_with(".staging"))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn sha256_matches_known_digest() {
        let dir = TempDir::new("rex-v04-blood-sha").unwrap();
        let file = dir.path.join("abc");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256(&fs::read(&file).unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn parses_real_formulas_to_macos_arm64() {
        let bfd = parse_formula(REAL_BFD_FORMULA).unwrap();
        assert_eq!(
            bfd.sha256,
            "f9a70153ac93bd2ad71ae68bff830117fbd78c62e0a64cb697902459f2bd5ac7"
        );
        assert!(bfd.url.contains("bfd-0.1.5-macos-arm64.tar.gz"));
        assert_ne!(
            bfd.sha256,
            "99146f3c0df48f9dab98eb3eb916d80a097b4d121a2afd2196fccd64c022040d",
            "must not pick the Linux build"
        );

        let bgrep = parse_formula(REAL_BGREP_FORMULA).unwrap();
        assert_eq!(
            bgrep.sha256,
            "dee688d0274f37107aac96eafc5f37cba7df2dbac00aa06e11bc685c518c37d1"
        );
        assert!(bgrep.url.contains("bgrep-0.1.9-macos-arm64.tar.gz"));
        assert_ne!(
            bgrep.sha256,
            "ed2705dd278fcbf027e82de9860c0a25935fba0586cabb504ddf240d2f95bea4",
            "must not pick the Linux build"
        );
    }

    #[test]
    fn latest_reads_only_the_two_formulas() {
        let net = FakeNet::new();
        net.put_formula("bfd", &formula_text("bfd", "https://anoma.ly/bfd.tar.gz", &"a".repeat(64)));
        net.put_formula(
            "bgrep",
            &formula_text("bgrep", "https://anoma.ly/bgrep.tar.gz", &"b".repeat(64)),
        );
        let fetch = net.fetch_fn();
        assert_eq!(
            latest_with(&fetch).unwrap(),
            Builds {
                bfd: "a".repeat(64),
                bgrep: "b".repeat(64)
            }
        );
    }

    #[test]
    fn rejects_untrusted_download_addresses() {
        let sha = "a".repeat(64);
        for url in [
            "http://anoma.ly/bfd.tar.gz",
            "https://evil.example/bfd.tar.gz",
            "https://anoma.ly.evil.example/bfd.tar.gz",
            "https://user@anoma.ly/bfd.tar.gz",
        ] {
            assert!(parse_formula(&formula_text("bfd", url, &sha)).is_none(), "{url}");
        }
        assert!(parse_formula(&formula_text(
            "bfd",
            "https://github.com/anomalyco/releases/download/v1/bfd.tar.gz",
            &sha
        )).is_some());
    }

    #[test]
    fn installs_from_nothing() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (builds, expected) = install_pair(&net, &bin, "1.0");
        assert_eq!(builds, expected);
        let (tools, builds) = installed(&bin).unwrap();
        assert_eq!(tools.bfd, bin.join("bfd"));
        assert_eq!(tools.bgrep, bin.join("bgrep"));
        assert_eq!(builds, expected);
        assert_eq!(
            fs::read_link(bin.join("bfd")).unwrap(),
            PathBuf::from(format!("bfd-{}", expected.bfd))
        );
        assert_eq!(
            fs::read_link(bin.join("bgrep")).unwrap(),
            PathBuf::from(format!("bgrep-{}", expected.bgrep))
        );
        for name in [format!("bfd-{}", expected.bfd), format!("bgrep-{}", expected.bgrep)] {
            let meta = fs::symlink_metadata(bin.join(&name)).unwrap();
            assert!(meta.file_type().is_file());
            assert_ne!(meta.permissions().mode() & 0o111, 0);
            assert_eq!(meta.permissions().mode() & 0o777, 0o755);
        }
        assert!(staging_entries(&bin).is_empty());
        assert_eq!(version(&bin).as_deref(), Some("bfd 1.0, bgrep 1.0"));
        drop(dir);
    }

    #[test]
    fn update_swaps_and_removes_the_old_build() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let old_build = bin.join(format!("bfd-{}", first.bfd));
        assert!(old_build.exists());

        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let archive = make_archive(&root.path, "bfd", &tool_script("bfd", "echo v2"));
        let new_sha = net.publish("bfd", &archive, "2.0");
        assert_ne!(new_sha, first.bfd);
        let fetch = net.fetch_fn();
        let builds = update_with(&bin, &fetch).unwrap();
        assert_eq!(builds.bfd, new_sha);
        assert_eq!(builds.bgrep, first.bgrep);
        assert!(!old_build.exists(), "older build should be removed");
        assert!(bin.join(format!("bfd-{new_sha}")).exists());
        assert_eq!(
            fs::read_link(bin.join("bfd")).unwrap(),
            PathBuf::from(format!("bfd-{new_sha}"))
        );
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn wrong_checksum_keeps_the_old_build() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let old_build = bin.join(format!("bfd-{}", first.bfd));
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let archive = make_archive(&root.path, "bfd", &tool_script("bfd", "echo v2"));
        let claimed = net.publish_mismatch("bfd", &archive, "2.0");
        let fetch = net.fetch_fn();
        let error = update_with(&bin, &fetch).unwrap_err();
        assert!(error.contains("bfd"), "{error}");
        assert!(error.contains("checksum"), "{error}");
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(builds.bfd, first.bfd);
        assert!(old_build.exists());
        assert!(!bin.join(format!("bfd-{claimed}")).exists());
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn missing_flag_keeps_the_old_build() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let old_build = bin.join(format!("bfd-{}", first.bfd));
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let script = tool_script("bfd", "MISSING=--show-errors");
        let archive = make_archive(&root.path, "bfd", &script);
        let new_sha = net.publish("bfd", &archive, "2.0");
        let fetch = net.fetch_fn();
        let error = update_with(&bin, &fetch).unwrap_err();
        assert!(error.contains("bfd"), "{error}");
        assert!(error.contains("--show-errors"), "{error}");
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(builds.bfd, first.bfd);
        assert!(old_build.exists());
        assert!(!bin.join(format!("bfd-{new_sha}")).exists());
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn hanging_tool_is_killed_and_keeps_the_old_build() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let old_build = bin.join(format!("bfd-{}", first.bfd));
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let script = tool_script("bfd", "sleep 30");
        let archive = make_archive(&root.path, "bfd", &script);
        let new_sha = net.publish("bfd", &archive, "2.0");
        let fetch = net.fetch_fn();
        let start = Instant::now();
        let error = update_with(&bin, &fetch).unwrap_err();
        assert!(start.elapsed() < Duration::from_secs(20), "should be killed promptly");
        assert!(error.contains("bfd"), "{error}");
        assert!(error.contains("too long"), "{error}");
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(builds.bfd, first.bfd);
        assert!(old_build.exists());
        assert!(!bin.join(format!("bfd-{new_sha}")).exists());
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn one_tool_failing_does_not_stop_the_other() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let bfd_archive = make_archive(&root.path, "bfd", &tool_script("bfd", "echo v2"));
        let bgrep_archive =
            make_archive(&root.path, "bgrep", &tool_script("bgrep", "echo v2"));
        net.publish_mismatch("bfd", &bfd_archive, "2.0");
        let new_bgrep = net.publish("bgrep", &bgrep_archive, "2.0");
        let fetch = net.fetch_fn();
        let error = update_with(&bin, &fetch).unwrap_err();
        assert!(error.contains("bfd"), "{error}");
        assert!(!error.contains("bgrep"), "{error}");
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(builds.bfd, first.bfd);
        assert_eq!(builds.bgrep, new_bgrep);
        assert!(bin.join(format!("bfd-{}", first.bfd)).exists());
        assert!(bin.join(format!("bgrep-{new_bgrep}")).exists());
        assert!(!bin.join(format!("bgrep-{}", first.bgrep)).exists());
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn an_archive_with_a_symlink_for_the_tool_is_refused() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let archive = make_symlink_archive(&root.path, "bfd");
        net.publish("bfd", &archive, "2.0");
        let fetch = net.fetch_fn();
        let error = update_with(&bin, &fetch).unwrap_err();
        assert!(error.contains("bfd"), "{error}");
        assert!(error.contains("archive"), "{error}");
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(builds.bfd, first.bfd);
        assert!(bin.join(format!("bfd-{}", first.bfd)).exists());
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    fn nothing_but_the_tool_leaves_the_archive() {
        let (dir, bin) = fixture();
        let net = FakeNet::new();
        let (first, _) = install_pair(&net, &bin, "1.0");
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let archive = make_traversal_archive(&root.path, "bfd", &tool_script("bfd", "# v2"));
        let listing = Command::new("/usr/bin/tar").arg("-tzf").arg(&archive).output().unwrap();
        assert!(String::from_utf8_lossy(&listing.stdout).contains("../evil"));
        net.publish("bfd", &archive, "2.0");
        let builds = update_with(&bin, &net.fetch_fn()).unwrap();
        assert_ne!(builds.bfd, first.bfd);
        assert!(!dir.path.join("evil").exists() && !bin.join("evil").exists());
        assert!(staging_entries(&bin).is_empty());
    }

    #[test]
    fn an_update_that_was_cut_off_does_not_stop_the_next() {
        let (_dir, bin) = fixture();
        fs::create_dir_all(bin.join(".staging")).unwrap();
        fs::write(bin.join(".staging/bfd"), "half").unwrap();
        fs::create_dir(bin.join(".staging/bfd.link")).unwrap();
        install_pair(&FakeNet::new(), &bin, "1.0");
        assert!(installed(&bin).is_some() && staging_entries(&bin).is_empty());
    }

    #[test]
    fn installed_rejects_broken_or_unsafe_links() {
        let dir = TempDir::new("rex-v04-blood-installed").unwrap();
        let bin = dir.path.join("bin");
        fs::create_dir(&bin).unwrap();
        let sha_bfd = "a".repeat(64);
        let sha_bgrep = "b".repeat(64);

        let setup = || {
            for (tool, sha) in [("bfd", &sha_bfd), ("bgrep", &sha_bgrep)] {
                let build = bin.join(format!("{tool}-{sha}"));
                fs::write(&build, "#!/bin/sh\n").unwrap();
                fs::set_permissions(&build, fs::Permissions::from_mode(0o755)).unwrap();
                let link = bin.join(tool);
                let _ = fs::remove_file(&link);
                symlink(format!("{tool}-{sha}"), &link).unwrap();
            }
        };

        setup();
        assert_eq!(
            installed(&bin),
            Some((
                Tools {
                    bfd: bin.join("bfd"),
                    bgrep: bin.join("bgrep")
                },
                Builds {
                    bfd: sha_bfd.clone(),
                    bgrep: sha_bgrep.clone()
                }
            ))
        );

        // Non-executable build.
        let bfd_build = bin.join(format!("bfd-{sha_bfd}"));
        fs::set_permissions(&bfd_build, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(installed(&bin).is_none());
        setup();

        // Broken link.
        fs::remove_file(&bfd_build).unwrap();
        assert!(installed(&bin).is_none());
        setup();

        // Link outside the folder, and wrong target shape.
        fs::remove_file(bin.join("bfd")).unwrap();
        symlink("/bin/sh", bin.join("bfd")).unwrap();
        assert!(installed(&bin).is_none());
        fs::remove_file(bin.join("bfd")).unwrap();
        symlink(format!("../outside/bfd-{sha_bfd}"), bin.join("bfd")).unwrap();
        assert!(installed(&bin).is_none());
        setup();

        // Build is itself a symlink.
        fs::remove_file(&bfd_build).unwrap();
        let outside = dir.path.join("outside");
        fs::write(&outside, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
        symlink(&outside, &bfd_build).unwrap();
        assert!(installed(&bin).is_none());
        setup();

        // Link is a regular file, not a symlink.
        fs::remove_file(bin.join("bfd")).unwrap();
        fs::write(bin.join("bfd"), "not a link").unwrap();
        assert!(installed(&bin).is_none());
    }

    #[test]
    fn concurrent_updates_finish_cleanly() {
        let (dir, bin) = fixture();
        let root = TempDir::new("rex-v04-blood-builds").unwrap();
        let bfd_archive = make_archive(&root.path, "bfd", &tool_script("bfd", ""));
        let bgrep_archive = make_archive(&root.path, "bgrep", &tool_script("bgrep", ""));
        let bfd_sha = sha256(&fs::read(&bfd_archive).unwrap());
        let bgrep_sha = sha256(&fs::read(&bgrep_archive).unwrap());
        let net = FakeNet::new();
        net.put_formula(
            "bfd",
            &formula_text("bfd", &archive_url("bfd", &bfd_sha, "1.0"), &bfd_sha),
        );
        net.put_formula(
            "bgrep",
            &formula_text(
                "bgrep",
                &archive_url("bgrep", &bgrep_sha, "1.0"),
                &bgrep_sha,
            ),
        );
        net.put_archive(&archive_url("bfd", &bfd_sha, "1.0"), &bfd_archive);
        net.put_archive(&archive_url("bgrep", &bgrep_sha, "1.0"), &bgrep_archive);

        thread::scope(|scope| {
            for _ in 0..2 {
                let bin = &bin;
                let net = &net;
                scope.spawn(move || {
                    let fetch = net.fetch_fn();
                    update_with(bin, &fetch)
                });
            }
        });
        let (_, builds) = installed(&bin).unwrap();
        assert_eq!(
            builds,
            Builds {
                bfd: bfd_sha,
                bgrep: bgrep_sha
            }
        );
        assert!(staging_entries(&bin).is_empty());
        drop(dir);
    }

    #[test]
    #[ignore = "downloads the Blood Tools"]
    fn downloads_and_installs_the_real_tools() {
        let dir = TempDir::new("rex-v04-blood-real").unwrap();
        let bin = dir.path.join("bin");
        let started = Instant::now();
        let builds = update(&bin).expect("real update should succeed");
        let elapsed = started.elapsed();
        eprintln!("Blood Tools installed {:?} in {elapsed:?}", builds);
        let (_, installed_builds) = installed(&bin).expect("should be installed");
        assert_eq!(installed_builds, builds);
        assert_eq!(latest().expect("latest should read formulas"), builds);
    }
}
