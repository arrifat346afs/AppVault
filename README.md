# AppVault

A native Linux AppImage manager written in Rust and egui/eframe. AppVault works with the files you already have: it discovers, inspects, integrates, launches, checks for updates, downloads replacements, and keeps rollback backups. The interface contains live application records; it has no example application data or web runtime.

![AppVault application library in dark mode](docs/screenshots/appvault.png)

## Run

The release files are in `dist/`:

```sh
chmod +x dist/AppVault-0.1.7-x86_64.AppImage
./dist/AppVault-0.1.7-x86_64.AppImage
# Or use the ordinary Linux executable:
./dist/appvault-0.1.7-linux-x86_64
```

AppVault starts with `~/Applications`. Settings accept another absolute directory (including `~/` shorthand). Automatic discovery, directory monitoring, desktop integration, and checks of confirmed sources are enabled initially. **Automatic installation of updates is disabled.** A missing application directory is created when automatic discovery is enabled.

On the first normal launch of the AppImage, **Install AppVault?** offers to move AppVault itself into the selected Applications folder and add its application-menu entry and icon. Accepting installs it as `AppVault.AppImage`; a file already in that folder keeps its existing filename. The move prepares and validates a file in the destination first, writes the launcher and installation record, and only then removes the original download. This also works across filesystems. Conflicting files and launchers belonging to other managers are never overwritten. Cancelling keeps portable use available; **Settings → AppVault installation & updates → Install / repair launcher** brings the offer back.

AppVault has a built-in update source pointing to this repository's GitHub Releases. Its own update checks use the configured check interval without requiring a URL or file pattern. Use **Check AppVault updates** and **Update AppVault** in Settings, or the sidebar update button when a release is available. Each self-update requires confirmation and a published checksum or signature, preserves the installed filename and location, and keeps rollback backups. The current window continues using its mounted version; close it and reopen AppVault from the application menu after updating. **Roll back AppVault** restores its most recent backup. Self-updates have a dedicated registration and are excluded from the ordinary application list and Update All. Native binaries do not offer the first-launch AppImage installer.

Only immediate regular files and links to regular files with a case-insensitive `.AppImage` extension are candidates. Directories, including `appman/` and `descify/`, are never traversed. The ELF/AppImage signatures and filesystem structure are checked; an extension alone is insufficient. Discovery never moves, renames, executes, or changes the permissions of an image. The first launch of a non-executable image asks before adding the owner execute bit.

The window supports native Wayland and X11, system/dark/light themes, grid/list layouts, search, sorting, application details, source configuration, and individual or bulk updates. Set `WINIT_UNIX_BACKEND=x11` if you explicitly want the X11 backend. No background daemon is installed: discovery and scheduled checks run while AppVault is open.

## Open a downloaded AppImage

After installing AppVault, right-click a trusted `.AppImage` in your file manager and choose **Open With → AppVault**. For an older installation, use **Settings → AppVault installation & updates → Install / repair launcher** from the updated AppImage. File managers that use the freedesktop MIME database can offer AppVault without a plugin or a running daemon. AppVault does not set itself as the default. To use double-click, select it as your preferred opener in the file manager if supported.

**Opening runs code.** Only choose this action for applications you trust. It validates the image and architecture, copies it into your configured Applications folder, makes the library copy executable, creates or reuses its menu entry, and launches it without opening the manager window. The original download is retained. Identical copies are reused; a different file with the same name is never overwritten or launched. An image already in the library is used in place. This explicit action works even if automatic desktop integration is off. If an open window has directory monitoring disabled, use **Rescan** to refresh the list.

The equivalent command is `appvault --open "/path/to/Example.AppImage"`. Use `--inspect` instead to inspect a download without running it. Errors go to standard error and, when available, a desktop notification.

## Build

Rust **1.95 or later**, a C/C++ compiler, CMake, pkg-config, and Linux development libraries are required. Dependencies are pinned in `Cargo.lock`. XZ and Zstandard support are compiled into the executable; FUSE, `unsquashfs`, and `mksquashfs` are **not required to inspect files or build our package**.

Debian/Ubuntu:

```sh
sudo apt-get install build-essential cmake pkg-config libxkbcommon-dev \
  libwayland-dev libegl1-mesa-dev libgl1-mesa-dev desktop-file-utils
cargo build --release --locked --bin appvault
cargo run --release --bin appvault
```

Arch Linux:

```sh
sudo pacman -S --needed base-devel cmake pkgconf libxkbcommon wayland mesa libglvnd desktop-file-utils
cargo build --release --locked --bin appvault
```

At runtime the host provides its glibc, graphics drivers, EGL/OpenGL, XKB, and the relevant Wayland or X11 libraries. `xdg-open` opens folders and websites. `update-desktop-database` is used if installed. GnuPG is optional, needed when verifying detached publisher signatures. Launching an older third-party AppImage may still require the FUSE version that its own runtime expects; inspection does not.

The delivered x86_64 packages are built against Ubuntu 22.04's glibc 2.35 baseline. Building locally against a newer glibc can raise the minimum supported distribution. The CI workflow builds on Ubuntu 22.04; native Wayland and X11 are both enabled. Other architectures can be built from source, but require a matching, reviewed runtime lock to package an AppImage.

The supplied `Sync Package A Icon.png` is embedded in the executable for the window and in-app branding. Packaging also includes the original PNG as `.DirIcon`, a named root icon, and a pixmap, plus standard hicolor sizes from 16 to 512 pixels. The launcher is `io.appvault.AppVault.desktop`, matching the window's Wayland app ID. See the [Wayland app ID convention](https://wayland.app/protocols/xdg-shell) and [icon theme specification](https://specifications.freedesktop.org/icon-theme/latest/).

For a standalone binary installed as `appvault` on your desktop session's `PATH`, install its launcher and icon without root:

```sh
appvault_data_dir="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm644 packaging/io.appvault.AppVault.desktop "$appvault_data_dir/applications/io.appvault.AppVault.desktop"
install -Dm644 "Sync Package A Icon.png" "$appvault_data_dir/icons/io.appvault.AppVault.png"
update-desktop-database "$appvault_data_dir/applications"
```

## Update mechanisms

| Provider | Discovery and behavior |
| --- | --- |
| AppImage embedded information | Reads `.upd_info` without running the runtime. Recognizes `gh-releases-zsync` and `zsync` transports. Unsupported transports stay visible in details for manual configuration. |
| GitHub Releases | Uses an explicit repository from embedded update information, an AppStream VCS URL, or user configuration. Save a repository or Releases URL once; each check resolves the current eligible release and compatible asset. Supports pinned tags, stable/prerelease preferences, wildcard asset patterns, SHA-256 digests, checksum manifests and detached `.asc`/`.sig` files. When the REST API is rate limited, a bounded public release-page lookup resolves the same repository without retrying that API during its cooldown. |
| GitLab Releases | Supports gitlab.com and manually configured self-hosted project URLs through the GitLab releases API and release asset links. Prerelease filtering uses common tag markers because the API does not expose GitHub's prerelease flag. |
| Zsync | Reads bounded control headers, resolves the target URL, checks declared length and SHA-1, and downloads the complete replacement. **Differential block reuse is not implemented.** A filename version can be overridden manually. SHA-1 checks integrity; it does not establish publisher identity. |
| AppStream | A manually configured HTTPS XML feed with release artifacts, locations, platform information and checksums. Multiple component feeds require an application asset pattern. Embedded historical release lists are never mistaken for an installed version or a live update endpoint. |
| Direct HTTPS / manual | User supplies the official asset URL, an optional offered version, and optional SHA-256. Checks can read the offered version from a versioned URL or the final download filename after an HTTPS redirect, without downloading the image. Without comparable versions, download and replacement are explicit manual actions; automatic installation remains disabled for that application. |

Repository names are never guessed from display names. Automatically discovered sources start **unconfirmed**. Open application details → Configure update source, verify the repository/download endpoint yourself, then select the verification checkbox and save. Unconfirmed sources are neither contacted nor downloaded. Confirmed choices persist across restarts and file renames detected by inode.

Automatic file matching is the default: save the verified repository URL once, then use **Update** when a newer release is available. Manual downloads are available through **Configure update source → Save and download…**. No file pattern is required. AppVault filters for Linux AppImage format and installed architecture, compares the installed filename and embedded application names, and uses release-version evidence to distinguish ordinary files from variants. A successfully resolved variant is remembered separately from custom rules, scoped to its source repository, and reused across restarts, renames, manager updates, and metadata refreshes. External file replacements invalidate that learned preference. Downloaded ELF architecture and filesystem contents are still validated before replacement. If the evidence cannot distinguish two variants, **Choose file** offers filenames to click once; no pattern needs to be written. A missing remembered variant requires confirmation before switching to a different one. Optional custom file rules remain available under **Advanced options**. Stable is the default channel. Version comparison accepts dated and partial versions as well as semantic-style versions. Uncomparable or missing versions get an explicit unknown state; they are not treated as newer or included in Update All. A confirmed source can still be downloaded manually after reviewing the replacement confirmation. GitHub checks use the public unauthenticated API and may be rate limited. The cards distinguish rate limits from other errors and show the full error on hover. Rate-limit responses pause requests to that metadata host until `Retry-After` / `X-RateLimit-Reset` permits another attempt; missing headers use an increasing cooldown starting at one minute. API cooldowns do not block the independent public release-page lookup. If the public website is also rate limited, its cooldown is honored too. The application stores the limited host and next permitted retry time so restarting does not immediately repeat a blocked request. Automatic checks use the configured interval and can return to the API after its cooldown. A repository URL, its `/releases` page, and `/releases/latest` are all accepted. The details panel and Activity retain the full diagnostic.

Release providers also recognize split AppImages named `Application.AppImage.part00`, `.part01`, and so on. Parts must be consecutive, start at zero, and belong to the same filename and release; a complete unsplit asset takes precedence when also present. Downloads stream in order into one temporary file with aggregate progress and cancellation. Published per-part SHA-256 digests are checked when present, and a checksum or detached signature for the **complete AppImage is required** before installation. Missing parts, failed requests, length/checksum mismatches, cancellation, or incompatible assembled images leave the installed file unchanged. Use a repository source for split releases, rather than a direct URL to one part. An absent AppImage produces a specific format/architecture diagnostic; other package formats are never substituted.

When a SHA-256/SHA-1 is supplied, a mismatch aborts replacement. If no checksum is available but a detached signature is published, GnuPG must validate it against a fully trusted key in your keyring or the full signing fingerprint configured for that source. Keys are never imported or fetched automatically. Configuring a fingerprint requires a detached signature even if a checksum also exists. Embedded AppImage `.sha256_sig` signatures and arbitrary signing formats are not currently verified; unsupported native update transports such as Pling are not automatically resolved.

## AppImage Store

Open **AppImage Store** in the sidebar to browse the [AppImage community catalog](https://appimage.github.io/) through its [JSON feed](https://appimage.github.io/feed.json). The Store is native egui: search application names, descriptions, and publishers, or filter by category. Cards show the publisher source, description, icon, and whether the application is already installed.

Each card's **Open link** button opens its publisher source in your system's default browser through `xdg-open`. If no source is available, it opens the application's catalog page.

Click a card or **Details** to open a centered application window with the full description, publisher, categories, license, download source, and an **Install** button. The window adapts to the available screen space, with a padded screenshot gallery above the description and installation controls that remain visible while scrolling. Up to four catalog screenshots can be browsed with Previous/Next; missing or unavailable screenshots are labeled. Screenshots load only for the open details window, share the bounded image download workers, and are limited to 8 MiB downloads, 4096×4096 input dimensions, and 1024×768 previews. Only the current preview stays in memory, with at most two pending screenshot requests. Older catalog caches are kept readable and refreshed to obtain screenshot metadata.

Select **Install** to resolve a compatible release and download it into your configured Applications folder. Downloads run in the background with progress, speed, and cancellation, validate the AppImage format and architecture, check available checksums/signatures, and create a desktop launcher. Applications are not launched automatically. The displayed source is confirmed by your Install click and saved for future updates; GitHub release links are followed dynamically rather than requiring a new URL each time. If several application variants cannot be distinguished, a centered dialog offers filenames to choose, without asking for a pattern. Existing files are never overwritten; installed applications are updated from the library instead.

The catalog provides publisher links rather than hosting the downloads. Automatic installation supports explicit GitHub repositories, GitLab projects, and HTTPS AppImage downloads, including endpoints exposing a download filename through redirects or headers. Catalog entries can be stale or lack a compatible AppImage; those failures are reported, and entries without an installable link retain access to their **Catalog page** from Details. AppVault does not guess repositories from names, run installation scripts, build upstream source code, or substitute other package formats.

Catalog access starts when you first open the Store. Cached results are displayed immediately, refreshed after 24 hours or with **Refresh**, and retained if the network is unavailable. Search and category filtering work on the cached data. Only visible cards request icons; icon requests are bounded to four concurrent downloads with eight pending UI requests and 128 resident textures. Catalog JSON is limited to 16 MiB and icons to 8 MiB before bounded rasterization. **Settings → Clear metadata and icon cache** clears Store caches too.

Store icons use the catalog's `/database/` asset directory. Older cached icon URLs are repaired automatically, without clearing your catalog. Temporary icon failures retry after 30 seconds and then two minutes; **Refresh** resets the retry limit. A loaded icon remains visible even if its disk cache cannot be written.

## Install an application from GitHub

1. Select **Add from GitHub** above the library and paste the application's official repository URL, such as `https://github.com/owner/repository`.
2. Select **Find**. AppVault looks for a published Linux AppImage matching your architecture and the release channel configured in Settings. The release card shows the version and download size, when known. Expand **Release Details** for the filename and destination. If several variants match, choose a file and select **Retry**.
3. Select **Install & Integrate**. A dedicated progress view tracks the download, validation, and desktop integration. You can cancel before the validated AppImage is saved; existing files are never overwritten.
4. Choose **Launch Application** to open it, or **Done** to close the confirmation. AppVault never launches the application automatically. If the installation fails, use **Retry** or **Back** and expand **Error Details** for diagnostics.

The repository and selected application family are remembered for future update checks, including after restarting AppVault. You do not need to paste the URL again. The explicit install creates a launcher even when automatic integration or discovery is disabled. If launcher creation fails, the valid download remains in the library with its source saved and a diagnostic explaining how to retry integration. Repositories without a compatible published AppImage report an error; source code and other package formats are not substituted.

## Add or edit an unknown source

For a one-time setup that keeps following new releases, enter a GitHub repository or Releases link such as `https://github.com/owner/repository`. AppVault recognizes it automatically and stores the repository, not a particular version's file URL. The same source is reused for future checks and downloads, including the public release-page fallback when the API is unavailable due to rate limiting. Leave Advanced options unchanged to use automatic file matching and follow new versions. Automatic installation is still an explicit Settings preference; no source needs to be re-entered for each update.

1. In **All Applications**, look for **Unknown source** on the application card or list row and select **Add source**. If a source was detected but has not been verified, select **Confirm source** instead. The same editor is available in application details and the context menu.
2. For a download link, select **Direct HTTPS download** (the default for applications with no source), then paste the actual AppImage download URL. Redirects and endpoints such as `https://example.org/download?platform=linux` work. A product homepage is not a download link; HTML is rejected during validation.
3. Optionally enter the offered version and SHA-256. You can instead choose GitHub, GitLab, zsync, or an AppStream feed and edit their provider fields. Existing provider settings are retained when reopening the editor.
4. Confirm that you verified the official source. **Save source** remembers it and checks for updates. **Save and download…** also opens a confirmation showing the source and destination; **Download and replace** then downloads, validates, backs up, and replaces the existing file.

Cards and list rows show **Update** only when a newer release is available. Up-to-date applications have no download or update button. When installed or offered versions are unknown, open **Configure update source → Save and download…** for an explicit manual download. This does not mark an update as newer or enable automatic installation. Nothing is launched automatically after the download. Use **Configure update source** in details to change or remove a saved source later.

The compact sidebar uses icons for **All Applications**, **Updates Available**, **AppImage Store**, and **Settings**. Hover over an icon for its label and application count; navigation labels also remain available to accessibility tools. Applications without a desktop launcher show an **Integrate** button directly on their card or list row. Integration and source setup are handled alongside each application rather than in separate sidebar pages.

## File and desktop-entry safety

Existing desktop entries are indexed from `$XDG_DATA_HOME/applications`, `$XDG_DATA_DIRS`, and the standard user/system directories. Matching resolves `Exec` and `TryExec` paths, quotes, escapes, field codes, symlinks, and identifiable wrappers (`env`, `nice`, `nohup`, `setsid`). Names are not used for identity. Arbitrary shell expressions and wrapper scripts are intentionally not executed or guessed; entries concealed behind such scripts may require manual review.

New entries are built from a whitelist of sanitized metadata, with an absolute, correctly quoted executable path and a unique `appvault-<id>.desktop` identifier. Embedded commands, actions, environment settings, and shell fragments are never copied into launchers. Icons are rasterized into bounded PNGs without resolving external SVG resources. Application entries and icons go into the user's XDG data directory without root access.

AppVault records a content hash for entries it creates. Automatic cleanup removes only unchanged entries matching that ownership record. Removed or renamed images are reconciled on the next scan; external and externally modified entries are retained during scanning. Removing an application requires confirmation and also removes its unchanged AppVault desktop entries. The dialog lists entries created by other tools or changed externally, with individual checkboxes to explicitly allow their removal. Selected entries are checked against the AppImage's actual `Exec`/`TryExec` target before deletion; names are never used for matching. If desktop cleanup fails, the AppImage is kept and the error is shown. Backups remain. No elevated privileges are requested for system entries; leave an unwritable entry unchecked to retain it.

An update:

1. Locks the application against simultaneous operations and checks its scan fingerprint.
2. Downloads over HTTPS into a temporary file beside the original, with progress, speed, cancellation, timeouts, and a 16 GiB safety limit.
3. Checks available checksums/signatures, validates ELF architecture and the replacement SquashFS filesystem, and rechecks that the original has not changed.
4. Copies and synchronizes a backup, preserves permission bits, then uses same-filesystem atomic replacement at the **original filename and location**.
5. Refreshes metadata and icons and retains the configured number of backups (at least one).

The original is never deleted before successful validation. Cancelled and failed downloads are discarded. Updating symbolic links and multiply hard-linked files is refused to avoid changing their semantics; manage the original file explicitly instead. AppVault never terminates an application. Best-effort `/proc` checks reject detected running images; process visibility restrictions and third-party runtimes can limit detection, so close the application before updating. External managers do not honor AppVault's locks; fingerprint checks detect ordinary concurrent changes, but AppVault cannot make other managers participate in its transaction.

Backups live beside each image in `.appvault-backups/<id>/`. This directory is ignored by discovery. “Roll back to previous version” restores the newest backup through the same validation/atomic replacement path and backs up the current file. The previous binary can also be recovered manually from that directory if AppVault cannot start.

## Metadata and persistence

Type 2 inspection reads ELF sections, SquashFS metadata, selected desktop/AppStream files, `.DirIcon`, and matching image resources. Gzip, XZ, Zstd and LZ4 SquashFS compression are supported. Type 1 ISO images are recognized and listed with a clear legacy metadata limitation. Embedded versions take precedence; when absent, a single explicit dotted version in the AppImage filename is used and identified as filename evidence in the metadata diagnostics. Architecture numbers and ambiguous filenames are not treated as versions, and AppStream release history is never substituted for the installed version. Remembered versions from managed updates survive metadata refreshes even when the original filename still contains an older version.

For verified direct download endpoints without a configured version, update checks follow HTTPS redirects and inspect the final URL and `Content-Disposition` filename using HEAD requests (or a header-only Range GET when HEAD is unsupported). This reads published versions such as LM Studio's `0.4.31-1` without downloading the application; it compares correctly with the installed `0.4.31+1`. The original dynamic source URL remains saved for future checks. Sources that expose no version still support manual downloads, with **Latest version unknown** shown separately from **Installed version unknown**. Unsupported filesystems or missing fields produce unknown values and diagnostics rather than made-up metadata. Input lengths, filesystem inode counts, XML nesting, image dimensions and extracted resource sizes are bounded. This is defensive parsing, not an OS sandbox around parser libraries.

Files use the XDG conventions:

| Location | Purpose |
| --- | --- |
| `$XDG_CONFIG_HOME/appvault/config.json` | Preferences; defaults to `~/.config/appvault/` |
| `$XDG_DATA_HOME/appvault/library.json` | Versioned application records, metadata fingerprints and confirmed sources |
| `$XDG_DATA_HOME/appvault/integrations.json` | Desktop-entry ownership hashes |
| `$XDG_DATA_HOME/appvault/locks/` | Per-application operation locks |
| `$XDG_CACHE_HOME/appvault/icons/` | Rasterized icon cache |
| `$XDG_CACHE_HOME/appvault/store/catalog.json` | Cached community catalog and refresh timestamp |
| `$XDG_CACHE_HOME/appvault/store/icons/` | Bounded PNG rasterizations of catalog icons |
| `$XDG_DATA_HOME/applications/` | Generated desktop entries |
| `$XDG_DATA_HOME/appvault/self-installation.json` | Registered AppVault AppImage path, content hash and self-update state |
| `$XDG_DATA_HOME/appvault/self-update-pending.json` | Verified replacement identity for recovery after an interrupted self-update |
| `$XDG_DATA_HOME/icons/hicolor/192x192/apps/` | Installed launcher icons |

State uses small, atomically replaced JSON documents rather than a database runtime. Malformed state/settings are reported and retained instead of silently overwritten. Unchanged AppImages reuse cached metadata. Startup scans and Rescan refresh desktop-entry associations and restore missing cached icons without resetting update checks. Settings → Cache → Clear metadata and icon cache forces fresh inspection. Settings include scan/monitor preferences, check frequency, release channel, backups, appearance, download concurrency, and optional automatic installation. Settings cards use two columns on wide windows and stack on smaller windows; Save settings stays above the scrolling content. AppVault's installation paths and version details are available under Installation details.

## Architecture

| Module | Responsibility |
| --- | --- |
| `scanner` | Shallow discovery, fingerprint caching, rename/removal reconciliation, nonrecursive notify watcher with 600 ms debounce |
| `appimage` | Bounded ELF, AppImage and filesystem-header validation; `.upd_info` reads |
| `metadata` | Selective SquashFS metadata reads, AppStream parsing and safe PNG/SVG icon rasterization |
| `versions` | Conservative filename version hints, build/prerelease suffixes and architecture-number rejection |
| `desktop` | XDG entry indexing, executable matching, sanitized integration and ownership tracking |
| `providers` | Extensible `UpdateProvider` trait; GitHub, GitLab, zsync, AppStream and manual/direct resolution |
| `updater` | HTTPS streaming, integrity checks, cancellation, locks, backups, atomic replacement and rollback |
| `installer` | GitHub/GitLab and direct-source inspection, compatible release preview, safe new AppImage installation and explicit desktop integration |
| `catalog` | Community feed parsing, publisher-source selection, search and installed-source indices, disk cache, bounded icon fetching |
| `self_manage` | First-launch AppImage installation, stable AppVault launcher, built-in release source and self-update registration |
| `storage`, `config` | Versioned atomic persistence, XDG paths and validated preferences |
| `launcher` | Direct process spawning and desktop folder/URL opening without shell evaluation |
| `tasks` | Single state coordinator, worker runtime, bounded checks/downloads, progress and notifications |
| `ui` | egui views, lazy textures, virtualized grid/list rows, dialogs, themes and animations |

The GitHub release-page fallback uses the maintained `scraper` / html5ever parser with bounded page sizes; it executes no JavaScript and accepts only same-repository, same-release GitHub asset links. Publisher checksums/signatures and the usual AppImage validation remain in effect. A changed website layout produces a clear error instead of guessing an asset.

Repository moves reported by GitHub's HTTPS redirects are followed during release-page lookup, including when the API is rate limited. The redirected repository becomes the reference for its release tag and asset links; off-site redirects, unrelated links inside HTML, and mismatched tags remain rejected. The saved repository URL can continue following future releases after a transfer. Install errors offer **Open GitHub Releases** under **Error Details** to inspect the publisher's release page.

The management modules do not depend on the graphical interface. Network operations use a two-thread Tokio runtime; filesystem work uses bounded blocking workers. Checks are limited to four concurrent providers and downloads to the selected limit. GUI work communicates through messages, and icon decoding runs off the UI thread. Only visible cards request textures.

Dependencies were checked against their current registry metadata and upstream documentation during implementation. `eframe 0.38` supports the installed compiler; `backhand 0.25.5` was selected over writing a custom SquashFS decoder and the newer `rust-fs-squashfs` project. The former has established read/write APIs, selectable compressors, and gives the packaging tool the same filesystem implementation used for inspection. `object`, `quick-xml`, `resvg`, `notify`, `reqwest`, and `tokio` provide maintained focused components.

## Tests and packaging

GitHub builds and publishes AppVault **only when manually triggered**. Open **Actions → Build and release → Run workflow**, select the branch, and run it. Pushes, pull requests, and new tags do not start builds. After formatting, Clippy, tests, packaging, and package verification succeed, the release job publishes the AppImage, standard Linux binary, and `SHA256SUMS` to GitHub Releases. No separate tag push or release-creation step is needed.

If a previous successful build only uploaded an Actions artifact, use **Actions → Publish existing build → Run workflow** with that build's numeric run ID. This publishes the saved AppImage, binary, and checksums without compiling again. It verifies the run's success, repository, source commit, package version, and artifact checksums; pull-request and fork artifacts are rejected.

For historical commits containing workflow changes, GitHub can require a maintainer-created version tag before the release-only job can publish. The normal **Build and release** workflow creates the tag for its current built commit automatically. Neither workflow moves an existing tag to a different commit.

The release version comes from `Cargo.toml`, with the matching package version in `Cargo.lock`. For a new release, bump both package-version entries before running the workflow. Publishing creates `v<version>` at the exact source commit that was built; an existing tag pointing to another commit fails the version check before building. Rerunning the same commit can complete an interrupted upload, and published immutable releases are left intact. Packaging stamps the version into desktop and AppStream metadata, and prerelease versions are published as prereleases. The built-in AppVault updater checks these published releases; a CI artifact alone is not a release. Editing the workflow or running local formatting checks does not publish anything.

```sh
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --all-targets --locked
bash packaging/build-appimage.sh
```

Tests construct real ELF/SquashFS fixtures and use isolated HOME/XDG directories and a local TLS server. They cover metadata absence, legacy/malformed images, shallow scans, mixed-case extensions, spaces and reserved characters, quoted/wrapped/symlink launchers, pre-existing integrations, ownership protection, version comparison, asset ambiguity, checksums, unconfirmed sources, failed/truncated/cancelled downloads, successful installation, locks, permission/path preservation, backup/rollback, and debounced filesystem events. They do not launch third-party fixture executables or edit the user's application library.

Packaging combines the official Type 2 runtime with a SquashFS AppDir using `examples/package.rs`. The runtime URL and SHA-256 are pinned in `packaging/runtime.lock`; a changed upstream binary fails the build until deliberately reviewed. Python 3 is needed by the packaging script only. `libgcc_s` is bundled; the host supplies glibc and its graphics stack. `dist/SHA256SUMS` covers both release artifacts. The package supports `APPIMAGE_EXTRACT_AND_RUN=1` for environments without a usable FUSE mount.

Read-only diagnostic commands:

```sh
./target/release/appvault --inspect /path/to/Application.AppImage
./target/release/appvault --scan "$HOME/Applications"
```

They print JSON and never integrate or launch files. Icons extracted for these commands are temporary. `RUST_LOG=appvault=debug` enables structured diagnostics.

Upstream references: [AppImage runtime](https://github.com/AppImage/type2-runtime), [desktop Exec specification](https://specifications.freedesktop.org/desktop-entry/latest/exec-variables.html), [egui/eframe](https://github.com/emilk/egui), [backhand](https://github.com/wcampbell0x2a/backhand).
