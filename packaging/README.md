# Building and releasing installers

Installers are built by GitHub Actions in [`.github/workflows/release.yml`](../.github/workflows/release.yml).

| Platform | Installer | Also built | Installs to |
|---|---|---|---|
| Windows (x64) | `arm-<ver>-x86_64.msi` | `.zip` | `C:\Program Files\arm\arm.exe`, added to the system `PATH` |
| macOS (Intel + Apple Silicon) | `arm-<ver>-macos-universal.pkg` | `.tar.gz` | `/usr/local/bin/arm` |
| Debian, Ubuntu, Mint… | `arm_<ver>-1_amd64.deb` | | `/usr/bin/arm` |
| Fedora, RHEL, Rocky, openSUSE… | `arm-<ver>-1.x86_64.rpm` | | `/usr/bin/arm` |
| Any x86_64 Linux | `arm-<ver>-x86_64-linux.tar.gz` | | wherever you unpack it |

Every release also includes a `SHA256SUMS` file.

The Linux binary is statically linked (musl), so the same `.deb`, `.rpm` and `.tar.gz` work on old and new distributions alike. The macOS binary is universal, so it runs natively on both Intel and Apple Silicon Macs.

## One-time setup

1. Create a repository on GitHub and push this project to it. `Cargo.lock` must be committed, because the builds use `--locked`.
2. In `Cargo.toml`, uncomment `repository` and set it to the repository URL.
3. Optional: in `Cargo.toml`, change the Debian `maintainer` address. It is currently your GitHub no-reply address. Use a real address if you want people to be able to contact you about the package.

That's all. Hosted GitHub runners need no secrets for unsigned builds.

## Making a release

1. Update `version` in `Cargo.toml` (for example to `0.2.0`), then run `cargo build` so `Cargo.lock` picks it up, and commit.
2. Tag the commit with the same version, prefixed with `v`, and push the tag:
   ```
   git tag v0.2.0
   git push origin v0.2.0
   ```
3. The **Release** workflow then:
   - checks that the tag matches `Cargo.toml` and stops if it doesn't;
   - runs clippy and the tests on Linux, Windows and macOS;
   - builds every installer;
   - installs each one on a clean runner and runs `arm -V` to make sure it works. The `.deb` is tested on Ubuntu, the `.rpm` in a Fedora container, the `.msi` on Windows (which also checks that `PATH` was updated and that uninstalling works), and the `.pkg` on macOS;
   - creates a **draft** GitHub Release with all the files and `SHA256SUMS` attached.
4. On GitHub, open **Releases**, review the draft, edit the notes if you like, and click **Publish**.

To build and test the installers without releasing anything, open **Actions → Release → Run workflow**. The files appear as downloadable artifacts on that run, and no release is created.

## Code signing (not set up)

The installers are **unsigned**, which works but causes warnings:

- **Windows:** SmartScreen shows "Windows protected your PC". Users click *More info → Run anyway*. Removing the warning needs a code-signing certificate. Options include Azure Trusted Signing (about $10/month) and certificates from commercial CAs. The workflow would sign `arm.exe` and the `.msi` with `signtool`.
- **macOS:** Gatekeeper blocks unsigned `.pkg` files downloaded in a browser. Users can right-click → *Open*, or allow it in *System Settings → Privacy & Security*. The `.tar.gz` has the same issue. Removing the warning needs an Apple Developer ID ($99/year): sign the binary (`codesign`) and the package (`productsign`), then notarize (`xcrun notarytool`).
- **Linux:** `.deb` and `.rpm` files installed directly don't need signing. Signing only matters if you later host an APT or YUM repository.

Signing needs certificates stored as GitHub secrets. I can add the steps once you have them.

## Building locally

Each platform has to be built on that platform (or in its CI runner):

```
# Linux packages (needs: cargo install cargo-deb cargo-generate-rpm)
cargo build --release
cargo deb --no-build
cargo generate-rpm

# Windows installer (needs: dotnet tool install --global wix --version 5.0.2)
cargo build --release
wix build packaging/windows/arm.wxs -arch x64 -d Version=0.1.0 -d BinDir=target\release -d SourceDir=. -o arm.msi

# macOS package
cargo build --release
mkdir -p pkgroot/usr/local/bin && cp target/release/arm pkgroot/usr/local/bin/
pkgbuild --root pkgroot --identifier io.github.nirwin81.arm --version 0.1.0 --install-location / arm.pkg
```

## Tool versions

Pinned in `release.yml`: cargo-deb 3.8.0, cargo-generate-rpm 0.21.1, and WiX 5.0.2. WiX 6 and later require accepting the WiX "Open Source Maintenance Fee" EULA, which charges organisations that make money from software. WiX 5 has everything this installer needs.

The `UpgradeCode` GUID in `packaging/windows/arm.wxs` must never change. Windows uses it to recognise a newer `arm` installer as an upgrade of the installed one.
