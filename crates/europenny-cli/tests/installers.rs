//! `install.sh` and `install.ps1` against a release in a temporary folder:
//! no network, no real home folder, and the user's PATH is never changed (the
//! function that would change it is replaced on Windows; the shell script only
//! prints a line). Each script is tested on the systems it is for.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn said(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// SHA256SUMS over one file, as `sha256sum` writes it.
fn write_sums(release: &Path, file: &str) {
    let sum = europenny_facts::sha256_file(&release.join(file)).unwrap();
    std::fs::write(release.join("SHA256SUMS"), format!("{sum}  {file}\n")).unwrap();
}

/// The names the scripts look for are the names the release workflow gives.
#[test]
fn the_scripts_know_every_target_of_the_release() {
    let read = |p: &str| std::fs::read_to_string(root().join(p)).unwrap();
    let workflow = read(".github/workflows/release.yml");
    assert!(workflow.contains("europenny-${GITHUB_REF_NAME}-${{ matrix.target }}"));
    let (sh, ps1) = (read("install.sh"), read("install.ps1"));
    let targets: Vec<&str> = workflow
        .lines()
        .filter_map(|l| l.trim().strip_prefix("target: "))
        .collect();
    assert_eq!(targets.len(), 4, "{targets:?}");
    for t in targets {
        let script = if t.contains("windows") { &ps1 } else { &sh };
        assert!(script.contains(t), "{t}");
    }
    // Windows PowerShell 5.1 reads a script without a mark as ANSI.
    assert!(ps1.is_ascii() && sh.is_ascii());
}

/// Each install line can be pasted alone: no comment behind it (zsh would
/// hand it to `sh` as arguments), and one system per block.
#[test]
fn the_install_lines_stand_alone() {
    for doc in ["README.md", "docs/SETUP.md"] {
        let text = std::fs::read_to_string(root().join(doc)).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        for script in ["install.sh | sh", "install.ps1 | iex"] {
            let i = lines
                .iter()
                .position(|l| l.ends_with(script))
                .unwrap_or_else(|| panic!("{doc}: no line ends with {script}"));
            assert_eq!((lines[i - 1], lines[i + 1]), ("```", "```"), "{doc}");
        }
        assert!(text.contains("cargo install --locked --git"), "{doc}");
    }
}

#[cfg(unix)]
#[test]
fn the_shell_installer() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    let home = tmp.path().join("home");
    let stub = tmp.path().join("stub");
    let name = "europenny-v9.9.9-aarch64-apple-darwin";
    for d in [&release, &home, &stub, &tmp.path().join(name)] {
        std::fs::create_dir_all(d).unwrap();
    }
    let script = |p: &Path, text: &str| {
        std::fs::write(p, text).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    script(
        &tmp.path().join(name).join("europenny"),
        "#!/bin/sh\necho europenny 9.9.9\n",
    );
    script(
        &stub.join("uname"),
        "#!/bin/sh\n[ \"$1\" = -s ] && echo \"$T_OS\" || echo \"$T_ARCH\"\n",
    );
    let archive = format!("{name}.tar.gz");
    let tar = Command::new("tar")
        .arg("-C")
        .arg(tmp.path())
        .arg("-czf")
        .arg(release.join(&archive))
        .arg(name)
        .status()
        .unwrap();
    assert!(tar.success());
    write_sums(&release, &archive);
    let run = |os: &str, arch: &str, args: &[&str]| {
        Command::new("sh")
            .arg(root().join("install.sh"))
            .args(args)
            .env("HOME", &home)
            .env("EUROPENNY_BASE_URL", &release)
            .env_remove("EUROPENNY_INSTALL_DIR")
            .env("T_OS", os)
            .env("T_ARCH", arch)
            .env(
                "PATH",
                format!("{}:{}", stub.display(), std::env::var("PATH").unwrap()),
            )
            .output()
            .unwrap()
    };
    let installed = home.join(".local/bin/europenny");
    let o = run("Darwin", "arm64", &["--dry-run"]);
    assert!(
        o.status.success() && said(&o).contains("Dry run"),
        "{}",
        said(&o)
    );
    assert_eq!(std::fs::read_dir(&home).unwrap().count(), 0);
    // Installed, and once more over itself.
    for _ in 0..2 {
        let o = run("Darwin", "arm64", &[]);
        let t = said(&o);
        assert!(o.status.success() && installed.is_file(), "{t}");
        assert!(
            t.contains("europenny 9.9.9") && t.contains("claude plugin install europenny"),
            "{t}"
        );
        assert!(t.contains("export PATH="), "{t}");
    }
    assert_eq!(
        std::fs::read_dir(installed.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    let o = run("Linux", "riscv64", &[]);
    assert!(
        !o.status.success() && said(&o).contains("cargo install"),
        "{}",
        said(&o)
    );
    // A program that does not start leaves the installed one, and nothing
    // else, in the folder.
    script(
        &tmp.path().join(name).join("europenny"),
        "#!/bin/sh\nexit 126\n",
    );
    let tar = Command::new("tar")
        .arg("-C")
        .arg(tmp.path())
        .arg("-czf")
        .arg(release.join(&archive))
        .arg(name)
        .status()
        .unwrap();
    assert!(tar.success());
    write_sums(&release, &archive);
    let before = std::fs::read(&installed).unwrap();
    let o = run("Darwin", "arm64", &[]);
    assert!(
        !o.status.success() && said(&o).contains("cargo install"),
        "{}",
        said(&o)
    );
    assert_eq!(std::fs::read(&installed).unwrap(), before);
    assert_eq!(
        std::fs::read_dir(installed.parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    // An archive that is not the one SHA256SUMS names.
    std::fs::remove_file(&installed).unwrap();
    std::fs::write(release.join(&archive), "other").unwrap();
    let o = run("Darwin", "arm64", &[]);
    assert!(
        !o.status.success() && said(&o).contains("checksum"),
        "{}",
        said(&o)
    );
    assert!(!installed.exists());
    // No archive, then no release at all: the other way is named.
    for gone in [release.join(&archive), release.join("SHA256SUMS")] {
        std::fs::remove_file(gone).unwrap();
        let o = run("Darwin", "arm64", &[]);
        assert!(
            !o.status.success() && said(&o).contains("cargo install"),
            "{}",
            said(&o)
        );
    }
}

#[cfg(windows)]
#[test]
fn the_powershell_installer() {
    let tmp = tempfile::tempdir().unwrap();
    let release = tmp.path().join("release");
    let name = "europenny-v9.9.9-x86_64-pc-windows-msvc";
    for d in [&release, &tmp.path().join(name)] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::copy(
        env!("CARGO_BIN_EXE_europenny"),
        tmp.path().join(name).join("europenny.exe"),
    )
    .unwrap();
    let powershell = |command: &str, envs: &[(&str, &Path)]| {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            command,
        ])
        .env_remove("EUROPENNY_DRY_RUN");
        for (k, v) in envs {
            c.env(k, v);
        }
        c.output().unwrap()
    };
    let archive = format!("{name}.zip");
    let pack = || {
        let _ = std::fs::remove_file(release.join(&archive));
        let o = powershell(
            "Compress-Archive -Path $env:T_FROM -DestinationPath $env:T_TO -CompressionLevel NoCompression",
            &[
                ("T_FROM", &tmp.path().join(name)),
                ("T_TO", &release.join(&archive)),
            ],
        );
        assert!(o.status.success(), "{}", said(&o));
        write_sums(&release, &archive);
    };
    pack();
    let dir = tmp.path().join("programs");
    let path_file = tmp.path().join("path.txt");
    let script = root().join("install.ps1");
    // The function that changes the user's PATH is defined here first, so
    // the script's own is never made.
    let run = |dry: bool| {
        let command = format!(
            "{}function Add-EuropennyUserPath([string]$Dir) {{ Add-Content -LiteralPath $env:T_PATH -Value $Dir }}; Get-Content -Raw -LiteralPath $env:T_SCRIPT | Invoke-Expression",
            if dry {
                "$env:EUROPENNY_DRY_RUN = '1'; "
            } else {
                // On this process's PATH only, which counts for nothing.
                "$env:Path += ';' + $env:EUROPENNY_INSTALL_DIR; "
            }
        );
        powershell(
            &command,
            &[
                ("EUROPENNY_BASE_URL", &release),
                ("EUROPENNY_INSTALL_DIR", &dir),
                ("T_PATH", &path_file),
                ("T_SCRIPT", &script),
            ],
        )
    };
    let o = run(true);
    let t = said(&o);
    assert!(
        o.status.success() && t.contains("Dry run: the checksum is right"),
        "{t}"
    );
    assert!(t.contains("would add") && !dir.exists() && !path_file.exists());
    for _ in 0..2 {
        let o = run(false);
        let t = said(&o);
        assert!(
            o.status.success() && dir.join("europenny.exe").is_file(),
            "{t}"
        );
        assert!(
            t.contains(concat!("europenny ", env!("CARGO_PKG_VERSION")))
                && t.contains("claude plugin install europenny"),
            "{t}"
        );
    }
    let added = std::fs::read_to_string(&path_file).unwrap();
    assert_eq!(added.lines().next(), dir.to_str(), "{added}");
    // A folder named from where the shell is, which is not where .NET is.
    // Of the files there, only an old program this script left is removed.
    let near = tmp.path().join("near");
    let backup = near.join("europenny.old-manual-backup.exe");
    let left = near.join(format!("europenny.old-{}.exe", "0a".repeat(16)));
    std::fs::create_dir(&near).unwrap();
    for p in [&backup, &left] {
        std::fs::write(p, "old").unwrap();
    }
    std::fs::remove_file(&path_file).unwrap();
    for _ in 0..2 {
        let o = powershell(
            "function Add-EuropennyUserPath([string]$Dir) { Add-Content -LiteralPath $env:T_PATH -Value $Dir }; Set-Location -LiteralPath $env:T_AT; Get-Content -Raw -LiteralPath $env:T_SCRIPT | Invoke-Expression",
            &[
                ("EUROPENNY_BASE_URL", &release),
                ("EUROPENNY_INSTALL_DIR", Path::new("near")),
                ("T_AT", tmp.path()),
                ("T_PATH", &path_file),
                ("T_SCRIPT", &script),
            ],
        );
        assert!(o.status.success(), "{}", said(&o));
    }
    assert!(near.join("europenny.exe").is_file());
    assert!(backup.is_file() && !left.exists());
    let added = std::fs::read_to_string(&path_file).unwrap();
    // The shell may write the long form of a short name (RUNNER~1).
    let first = Path::new(added.lines().next().unwrap());
    assert!(first.is_absolute(), "{added}");
    assert_eq!(
        first.canonicalize().unwrap(),
        near.canonicalize().unwrap(),
        "{added}"
    );
    let exe = dir.join("europenny.exe");
    let before = std::fs::read(&exe).unwrap();
    // A new program that does not start: the old one, and nothing else, is
    // left.
    let kept = |o: Output, why: &str| {
        assert!(
            !o.status.success() && said(&o).contains(why),
            "{}",
            said(&o)
        );
        assert_eq!(std::fs::read(&exe).unwrap(), before);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    };
    let packed = tmp.path().join(name).join("europenny.exe");
    std::fs::write(&packed, "no program").unwrap();
    pack();
    kept(run(false), "cargo install");
    std::fs::copy(env!("CARGO_BIN_EXE_europenny"), &packed).unwrap();
    pack();
    let mut running = Command::new(&exe)
        .args(["mcp", "serve", "--read-only", "--data"])
        .arg(tmp.path().join("none"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let o = run(false);
    drop(running.stdin.take());
    let _ = running.wait();
    // A running program is replaced; the old one goes with the next install.
    assert!(
        o.status.success() && said(&o).contains("restart Claude Code"),
        "{}",
        said(&o)
    );
    assert_eq!(std::fs::read(&exe).unwrap(), before);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
    let o = run(false);
    assert!(o.status.success(), "{}", said(&o));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::write(release.join(&archive), "other").unwrap();
    let o = run(false);
    assert!(
        !o.status.success() && said(&o).contains("checksum"),
        "{}",
        said(&o)
    );
    assert!(!dir.exists());
    for gone in [release.join(&archive), release.join("SHA256SUMS")] {
        std::fs::remove_file(gone).unwrap();
        let o = run(false);
        assert!(
            !o.status.success() && said(&o).contains("cargo install"),
            "{}",
            said(&o)
        );
    }
}
