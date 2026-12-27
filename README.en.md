<p align="center">
  <img src="assets/app.png" alt="Peregrine Falcon" width="92">
</p>
<h1 align="center">Peregrine Falcon 1.0</h1>
<p align="center">A native download manager for Windows x64, built with Rust and GPUI</p>
<p align="center">
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest/download/Peregrine-Falcon-1.0-windows-x64.zip"><strong>Download for Windows</strong></a> ·
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest/download/Peregrine-Falcon-Extension-1.0.zip">Browser extension</a> ·
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest">Release notes</a> ·
  <a href="LICENSE">MIT</a>
</p>

[简体中文](README.md) · **English**

Peregrine Falcon downloads files over HTTP and HTTPS and supports HLS video on demand, magnet links, BitTorrent files and eD2k file links. You can choose individual files from a torrent before downloading. Requests from your browser and clipboard appear in one list, with duplicates grouped together.

**The interface is in Simplified Chinese.** No sign-in is required. Files stay on your computer, and automatic updates are off by default.

The desktop app and extension are both at version `1.0.0`. The project is available under the [MIT License](LICENSE). See the [third-party notices](THIRD-PARTY-NOTICES.txt) for dependencies and their licenses.

## Quick start

Extract the entire desktop ZIP, keeping its folder structure intact. Run **Peregrine Falcon.exe**. Press **Ctrl+N**, enter one link per line, click **浏览** (Browse) to choose a folder and start the download. You can also drop a local torrent file into the window or pass links and absolute paths to torrent files as command-line arguments when starting the app. Turn off **添加后立即下载** (Start immediately) to add paused downloads and start them later.

- **全部任务** (All tasks) opens by default at the top of the sidebar. It lists every task outside the Recycle Bin. In All tasks, **下载中** (Downloading) and **已完成** (Completed), the red **移至回收站** (Move to Recycle Bin) button on each row removes only that row after confirmation, even if you have selected other tasks.
- In **回收站** (Recycle Bin), use **还原记录** to restore a record or **永久删除记录** to delete it permanently. Deleting records permanently or emptying the bin leaves completed files on disk. Removing an unfinished task may discard partial data.
- Set the number of simultaneous downloads in **设置 → 下载设置** (Settings → Download settings). Additional tasks wait in the queue. You can pause, resume or retry individual tasks. The toolbar's Pause and Resume commands apply to selected tasks, or to the current filtered list if nothing is selected.

### Minimize, close or quit

Click **−** in the upper-right corner or click the app's taskbar button to minimize the window. The button stays on the taskbar. Click it again to restore the window. With close-to-tray enabled, only closing the window hides the taskbar button. Click the Peregrine Falcon icon in the Windows notification area or launch the app again to bring the window back.

The first time you click **×** or press **Alt+F4** in the main window, **关闭窗口时** asks what to do when you close it. A new profile defaults to **收至系统托盘** (Minimize to tray), which keeps downloads running and preserves drafts. Choose **退出程序** (Quit) to end the session and keep added tasks and their progress. Confirm to remember your choice for future sessions. Press **Esc** or click **取消** (Cancel) to return without saving a preference.

You can change **关闭窗口时收至托盘** (Close to tray) later in **设置 → 下载设置** and save your settings. To quit regardless of this preference, right-click the tray icon and choose **退出 Peregrine Falcon**.

See the [portable edition guide](PORTABLE.md) for installation, the first upgrade and examples of separate profiles.

## From link to finished file

### Open the download window when you copy a link

On Windows, **复制链接时唤起下载窗口** (Open the download window when copying links) is on by default. While Peregrine Falcon is running, including in the tray, copy a complete direct download link, magnet link, standard eD2k file link or supported Xunlei link in another app to open **新建下载** (New download). Copy one link per line, up to 100 links and 64 KiB in total. You must confirm before the app adds any tasks.

The app checks links locally and keeps no clipboard history. It ignores anything already on the clipboard when the app starts or monitoring resumes. It also skips ordinary web pages, links mixed with explanatory text, common sensitive parameters and text marked to exclude it from clipboard monitoring. Copying the same set of links again in quick succession produces only one request. If the window doesn't open, press **Ctrl+N** and paste the links manually.

To disable monitoring, turn off **复制链接时唤起下载窗口** in **设置 → 系统与通知** (Settings → System and notifications) and click **保存设置** (Save settings). This setting works independently of the extension. Copying a link cannot launch the app after you quit.

### Review several links at once

Automatic browser handoffs, links sent manually from the extension and links detected on the clipboard all go to the same **新建下载** list. Incoming links restore the window if it is minimized or in the tray. If you're filling in a download form or editing settings, the app keeps your changes and waits until you finish before showing the links.

1. Keep sending links while the list is open. New entries are checked by default. Repeat requests for the same source share one row, and a row you unchecked stays unchecked. Different URLs can refer to different files even if their names match. The app identifies magnets by BTIH and file selection, and eD2k links by file hash and byte count.
2. Click a row or press **Space** to toggle its checkbox. Use **↑ / ↓** to move between rows, **Home / End** to jump to the first or last row and **Ctrl+A** to check all rows. Click **全选** (Select all) in the header to check all rows, or to clear them if all are checked. When there's only one row, click **编辑** (Edit) or press **F2** to change its details.
3. Check the selected count and destination, then click **立即下载** (Download now) or press **Ctrl+Enter**. To add paused tasks, turn off **添加后立即下载** and click **添加任务** (Add tasks). The browser keeps any unchecked downloads. Press **Esc** or click **取消** to dismiss the list without adding tasks.

If a source matches an existing task, the app skips it and leaves the corresponding browser download in place. When all entries are duplicates, the app opens the existing task details. Failed tasks and records in the Recycle Bin are excluded from this check.

### Choose files from a torrent

![Selecting a single video from a torrent](docs/images/torrent-selection.png)

Opening a local `.torrent` file shows its file list immediately. For a magnet link, click **选择文件** (Select files) on the right. If your browser or clipboard sent several magnets, you can choose files for each one separately. Fetching a file list contacts the BitTorrent network. Peers may see your IP address and the torrent's info hash. The preview retrieves only metadata and starts no file transfers.

Click **取消全选** (Clear all), check the files you want, review the count and size in the upper-right corner, then click **确认选择** (Confirm selection). Back in the new download window, click **立即下载**. If you skip the picker, the app follows the magnet's `so` parameter or downloads all files if the parameter is absent. Press **Esc** to discard edits and keep your last confirmed selection.

Only selected files appear in the destination folder. A BitTorrent piece can span file boundaries, so the app may temporarily store adjacent data to verify a piece. An explicit magnet selection can contain up to 4,096 entries. Selecting all files requires no individual entries.

### Preview a link

Paste one public HTTP or HTTPS URL without credentials or tokens into the regular new download window. Click **解析** (Inspect) to see the responding site, suggested filename, file type, size and support for segmented downloads and resuming. If the server omits the length, the size appears as unknown. Click **填入文件名** (Use filename) to accept the suggestion. Inspection contacts the server and may use up a single-use link. Press **Esc** to leave the preview and keep your draft. **添加种子** (Add torrent), **浏览** and local manifest selection use native Windows dialogs. Canceling a dialog preserves the previous contents.

For an HLS master playlist with multiple quality levels, choose one to inspect its on-demand playlist and click **采用此清晰度** (Use this quality). This step reads only playlists and fetches no media segments. You can go back and choose another quality. Watch for **可能无声** (May have no audio). The app filters out streams that require separate audio and video tracks to be merged.

### Verify a completed download

Open the details of a completed single-file task and click **校验文件** (Verify file) to calculate its SHA-256 digest locally. Copy the result or compare it with a publisher's 64-digit hexadecimal digest or the corresponding line from `SHA256SUMS`. If you leave the expected value blank, the app just displays the calculated digest. If the values differ, check the version, filename and source of the expected digest. Click **打开目录** (Open folder) to see the downloaded file.

## Settings

Click the gear in the upper-right corner. All nine pages share one draft. **保存设置** applies changes across all pages and **取消** discards preference changes. Registering or removing a browser connection and changing whether the app starts with Windows take effect immediately.

| Page | Options |
| --- | --- |
| 下载设置 · Downloads | Set the default folder, 1–32 simultaneous tasks, 1–16 connections per task, download and upload limits, and whether closing the window sends it to the tray. |
| 文件管理 · Files | Remember the last folder, create subfolders by file type and check for filename conflicts before adding a task. Sorting and conflict checks apply to HTTP, HLS and eD2k. Each BitTorrent task has its own folder. |
| 网络与协议 · Network and protocols | Set connection and read timeouts, HTTP retry counts and delays, the magnet resolution timeout, and HLS segment concurrency and retries. Leave the proxy blank to use system settings, enter `direct` for a direct connection or enter an HTTP or HTTPS proxy URL without credentials. eD2k requires a direct connection and won't start with an explicit HTTP or HTTPS proxy. |
| 站点规则 · Site rules | Set simultaneous tasks, connections per task and an overall speed limit for the original download domain or IP address. Up to 128 rules apply to HTTP and HLS. |
| 分时限速 · Scheduled limits | Change the download limit daily on a local-time schedule. A period can span midnight. The regular limit returns at the end of the period. |
| 浏览器扩展 · Browser extension | Register or remove native connections for Chrome and Edge, open the extension folder and check the time, version and handoff mode of the last successful connection. |
| 系统与通知 · System and notifications | Start at Windows sign-in, open the download window when you copy links, prevent automatic sleep during downloads and set separate success and failure notifications. You can still put the computer to sleep manually or turn off the display. |
| 外观与声音 · Appearance and sound | Adjust transparency and preview or disable completion and failure sounds. Starting or resuming a download is always silent. |
| 软件更新 · Software updates | Set the update manifest, optional full package URL and automatic update policy, or select a local signed manifest. |

Set a speed limit to 0 for unlimited speed. All protocols share one limit on simultaneous tasks. HTTP, HLS and eD2k share one download speed limit. BitTorrent enforces the same value separately, so combined traffic can exceed the configured rate when both groups are active. This applies to regular and scheduled limits. The minimum nonzero BitTorrent limit is 16 KiB/s for either direction. Speed changes take effect immediately. Proxy and transfer timeout changes apply to new or resumed tasks.

**Site rules** accept a complete URL and keep only the domain or IP address when you save. Domain rules include subdomains, with the most specific match taking priority. For example, you can allow two simultaneous tasks for `media.example.org` while other subdomains follow `example.org`. Click **应用到列表** (Apply to list), then **保存设置**. Tasks under the same rule share the site's download limit. Set it to 0 to inherit the global limit. Site speed limits apply immediately. Task and connection counts apply to new or resumed downloads.

**Transparency** defaults to 50%. At 0% the Gaussian blur is strongest. At 100% the glass is clear. Drag to preview changes live. Switching settings pages keeps the same background. On the appearance page, use the arrow keys to adjust by 1 percentage point or hold **Shift** to adjust by 10. **Home** and **End** jump to the two extremes. **恢复默认** (Restore defaults) resets both appearance and sound.

**Download sounds** are on by default. If several tasks finish together, the app plays a single sound, giving failures priority. Opening the app or restoring history doesn't replay notifications. The two original PCM effects were created with Sound, adjusted for level and embedded in the app. You can switch Windows notifications and app sounds on or off independently.

## Supported transfers and limits

- **HTTP and HTTPS** use multiple connections to write to one file when the server supports ranges and the app can verify the data reliably. For files of at least 24 MiB with multiple connections enabled, idle connections can take over ranges that others haven't downloaded yet. Task details show a segment map and recent speeds. Before resuming, the app checks remote identifiers and local segment digests. It starts over if it can't resume safely.
- **Replacing a link** is available in the details of a paused or failed regular HTTP task. Checking the new URL contacts the server and may consume a single-use link. The app reuses saved progress only if it can confirm that the final resource is the same.
- **BitTorrent** supports v1 torrents, hybrid torrents with v1 data, their magnet links and v1 info hashes. You can select individual files from local torrents and magnet links. Magnet selections follow BEP 53. Torrent metadata is limited to 10 MiB and selection lists to 4,096 entries. Verifying pieces that span files may require temporarily downloading adjacent data and fetching it again after a restart. Seeding stops when the download finishes.
- **Adding public trackers automatically** can be disabled in **设置 → 网络与协议** (Settings → Network and protocols). For public magnets and local torrents, the app adds up to eight endpoints per task from [ngosang/trackerslist](https://github.com/ngosang/trackerslist), skipping duplicates. It skips this step if it finds a private flag, an unknown tracker or sensitive parameters. Public trackers may receive your IP address and BTIH. A magnet alone may lack a private flag until the app retrieves its metadata. Turn this feature off before adding private material.
- **Task details** open from the lower-right action bar. Overview, activity, files and status appear on one page. You can copy the name, directory, GID, BTIH and eD2k hash. The interface hides authentication parameters in source URLs.
- **Peer discovery for magnet links** uses trackers and a dual-stack IPv4/IPv6 DHT. The engine supports TCP and outbound uTP. UPnP port mapping and LAN broadcasts are disabled. Under **网络与协议**, you can change the default 180-second magnet resolution timeout to 15–900 seconds. The app caches the IDs and UDP addresses of up to 32 responsive public nodes in `bt\dht-nodes-v1.json` under the user data folder. It ignores entries older than 24 hours. DHT requires UDP connectivity. If resolution times out or no peers are online, try again later or use a local torrent file from the publisher.
- **HLS video on demand** supports unencrypted direct links whose paths end in `.m3u8`, with TS or fragmented MP4 segments. For master playlists, the app prefers compatible high-bandwidth variants with audio and video together. It fetches segments in parallel, writes them in order and verifies saved data when resuming.
- **Other links** include Xunlei links that wrap a supported resource. The app doesn't support v2-only torrents, FTP/SFTP, live or encrypted HLS, merging separate audio and video tracks, MPEG-DASH or extracting videos from specific platforms. Ordinary page URLs may download only HTML.

### eD2k file links

Use `ed2k://|file|filename|bytes|32-digit-hex-hash|/`. Encode the filename as UTF-8 and use `%20` for spaces. Files can range from 1 byte to 256 GiB. The app rejects server links, server list links and additional source fields. You can't rename a file or choose individual subfiles when adding an eD2k task.

Once you confirm and start a task, the app checks for `server.met` in the user data folder if there is still data to download. The default location is `%LOCALAPPDATA%\PeregrineFalcon\server.met`. If you set `PEREGRINE_HOME`, the app looks in that folder instead. It requests `https://upd.emule-security.org/server.met` over HTTPS only when the local file is absent. You can supply an uncompressed list of up to 1 MiB from a trusted source. If an existing list is invalid, replace it and retry.

The app asks servers for sources using the file hash and size. It makes outbound TCP connections only to public IPv4 servers and peers, with at most four simultaneous download peers per task. Kad, inbound callbacks, Low ID sources that require a callback and connections that require obfuscation are unsupported. Peers can see your IP address. Offline servers, blocked ports or missing parts among available sources can prevent a download from finishing.

The app checks part and file hashes, discards corrupt data and rechecks existing parts when resuming. Only complete, verified and saved parts count toward progress, so the percentage can briefly stay still even when the speed indicator shows activity.

### Disk space

The regular new download window shows available space when the app can read the local folder's volume information. It also estimates the size of a single eD2k link or a magnet with exactly one valid `xl` field. **空间可能不足** (Space may be insufficient) is an early estimate. A magnet's declared size is only a guide.

When the size is known, HTTP, HLS, eD2k and BitTorrent tasks check free space on the destination volume before writing and account for reusable data. For magnets, the check uses the actual selected files after resolution. If space is short, the task row shows how much more you need. Open **任务详情** (Task details) to compare free space with required space, then free up space and click **重试** (Retry). If the total size or available space is unknown, the download may proceed. The check reserves no disk space for concurrent tasks.

## Edge and Chrome

The optional extension connects to the desktop app through Native Messaging. Use version 106 or later of Chromium-based Edge or Chrome. In **设置 → 浏览器扩展** (Settings → Browser extension), click **注册连接** (Register connection) for your browser. Open `edge://extensions/` or `chrome://extensions/`, enable Developer mode and load the unpacked `browser\extension` folder. Click the Peregrine Falcon toolbar icon and check for **已连接** (Connected).

| Goal | Steps and permissions |
| --- | --- |
| Send links manually | Right-click a link to send it, paste a direct link or click **查找页面资源** (Find page resources) and choose items to send. This requires neither download management permission nor persistent site access. |
| Open the app for future downloads | Under **接管设置** (Handoff settings), enable **自动接管下载** (Automatically handle downloads) and grant the `downloads` permission. This is off by default. Grant permission once per browser profile. The rules keep working after you close the popup or restart the browser. |
| Select resources on the right side of a page | Enable **网页资源悬浮栏** (Floating resource bar) separately. Grant `webRequest` and site access for `http://*/*` and `https://*/*`. The extension inspects ordinary pages and response details from some completed requests locally. When it finds eligible resources, it displays a button. Click an item or select several to send. |

Automatic handoff of browser file downloads applies only to public, direct HTTPS links that the browser considers safe and that meet the file extension and size rules. The default minimum is **0 MiB**, which includes files of unknown size. The browser keeps downloads with query parameters, fragments, credentials or risk warnings. **On QQ Software Center (Tencent Software Center), choose 直接下载 (Direct download).** The extension skips software manager launchers.

In the desktop **新建下载** list, check the items you want to hand off, review the destination and click **立即下载** or **添加任务**. The browser continues transferring data while you decide. To allow time to confirm small files, the extension may delay the browser's final save by up to 12 seconds without changing the filename. Canceling or encountering an error releases the download early. If the timer expires, the browser keeps the task.

The extension cancels a browser download only after the desktop app confirms that the task is queued, and only if the original download still matches and is in progress. If you press **F2** and change the link, the app treats it as a manual addition and the browser keeps the original. If the desktop task fails after entering the queue, the browser won't restart the original automatically. If both downloads finish, you may have two copies.

With both switches on, you can also left-click recognized magnet, eD2k and Xunlei links. If sending fails, click **交还浏览器** (Return to browser) to let the browser open the original link with the default application. These protocol links don't create a browser download first.

The extension works with public resources only. It forwards neither cookies nor authentication headers and cannot retrieve protected media. If a page has exactly one matching pair of magnet and eD2k links with the same filename and byte count, you can switch between them in one row. See the [extension guide](browser/README.md) for more actions, permissions and troubleshooting.

## Updates and releases

For your first upgrade from **0.1.0**, quit the old version, fully extract the new one and launch it with your existing user data folder. In **设置 → 软件更新** (Settings → Software updates), use the publisher's preset or supplied HTTPS **更新清单** (Update manifest). GitHub releases include the URLs for this repository's signed manifest and full package. Direct source builds include no update URLs by default.

For offline updates, place the signed `manifest.json`, full `.pff` package and optional `.pfd` patch in the same folder and click **选择本地清单** (Choose local manifest). Local updates read files only from that folder. The optional **全量包地址** (Full package URL) is for downloading a full package online. A signed manifest is still required.

New profiles default to **手动更新** (Manual updates). Choose one of three startup policies to enable automatic checks, then click **保存设置**.

- **仅检查** (Check only) tells you when a new version is available.
- **自动下载** (Download automatically) downloads and verifies the update, then waits for you to install it.
- **空闲安装** (Install when idle) also restarts the app to install the update after 60 consecutive seconds of inactivity in the background, with no active or queued tasks, open dialogs or pending drafts.

The client verifies the manifest signature using its built-in Ed25519 public key. It checks the application, platform, validity period and version, then verifies the file length and SHA-256 digest. If the installed files match the patch baseline, the client tries the patch first. If the baseline differs or the patch fails, it uses the full package from the same signed manifest.

Pause or finish downloads before restarting to install an update. The updater waits for the old process to exit, replaces managed files and checks that the new version starts correctly. If installation fails, it tries to restore the previous version. After an interrupted installation, the next launch may offer to continue with a package that the app has verified again.

Reload the extension in your browser after its files change. Publishers can use the [offline release guide](docs/RELEASING.md) to produce the desktop ZIP, extension ZIP, signed manifest and update packages. The private signing key stays on the release machine. The source tree contains only the public key.

## Keyboard shortcuts

| Keys | Action |
| --- | --- |
| Ctrl+1 / Ctrl+2 / Ctrl+3 / Ctrl+4 | Switch to All tasks, Downloading, Completed or Recycle Bin in the task list |
| Ctrl+N / Ctrl+V | Start a new task, or create one from the clipboard when focus is outside a text field |
| ↑ / ↓, Home / End | Move to the previous, next, first or last row in the new download list |
| Space / F2 | Toggle the current checkbox, or edit download details when there's only one row |
| Ctrl+Enter | Submit the current form |
| Ctrl+F | Search the current view by name or link |
| Ctrl+A | Check all entries in the new download list, or toggle selection of all visible tasks in the main list |
| Ctrl+click / Shift+click | Toggle one selection or select a range |
| Enter / Delete | Open the selected task's details or confirm removal of a record |
| Alt+F4 | Close the main window according to your preference, prompting on first use |
| Esc | Dismiss the current dialog, clear the search or clear the selection |

## Local data

The default user data folder is `%LOCALAPPDATA%\PeregrineFalcon`. Set the `PEREGRINE_HOME` environment variable to another absolute path to isolate a profile. Only one instance can write to a given profile at a time. Download history and the queue may contain full URLs, temporary signature parameters and local paths. Keep these files private.

## Windows development

Install the stable Rust x64 MSVC toolchain, Visual Studio C++ Build Tools, the Windows SDK and CMake. The project uses the Rust 2024 edition and was developed with Rust 1.101.0. The first build requires access to crates.io or a complete Cargo cache. Keep `Cargo.lock`, `vendor/gpui`, `vendor/rqbit` and `vendor/librqbit-utp` in place. Node.js 22 or later is recommended for extension tests.

```powershell
cargo run --locked
cargo fmt --package peregrine-falcon -- --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo test --locked --all-features --all-targets
node --test
.\package-windows.ps1 -OutputDirectory .\dist
```

`package-windows.ps1` builds the Windows x64 release, checks its architecture and file digests, and creates a `PeregrineFalcon` folder and `SHA256SUMS` in the specified directory. The script stops if the target folder already exists. Pass `-SkipBuild` if you've already built the standard Release executable for the same version. Use [prepare-release.ps1](prepare-release.ps1) for signed update packages.

## Code guide

- `src/ui.rs` and `src/ui/` implement GPUI windows, forms, virtualized lists and animations. On Windows, foreground animations follow the vertical sync events of the monitor containing the window. The app stops requesting frames when idle, falls back to GPUI's default clock when the driver lacks support and respects Windows animation settings.
- The [local GPUI renderer](vendor/gpui/PEREGRINE.md) processes only the current window's background, gives the sidebar its own blur layer and draws controls and text last. It skips Gaussian blur at 100% transparency and retains a translucent surface if GPU filters are unavailable.
- `src/session.rs` handles queue acknowledgments and SQLite persistence, processing submitted operations before exit. `src/storage.rs` manages settings, history and Recycle Bin transactions.
- `src/ui/incoming.rs` combines incoming links and detects duplicate sources. `src/ui/forms/incoming_view.rs` displays the checklist. `src/ui/close.rs` handles the first close prompt.
- `src/site_rules.rs` matches site rules, `src/engine/capacity.rs` limits concurrent tasks and `src/verify.rs` computes local file digests.
- `src/engine.rs` combines task snapshots. `src/engine/http/` handles HTTP ranges, resuming, retries and HLS. `src/engine/http/ed2k/` implements eD2k source discovery, transfers and verification. `src/engine/bt.rs` and its submodules use the [bundled librqbit 9.1.0 fork](vendor/rqbit/PEREGRINE.md) to discover peers and transfer pieces. `src/engine/disk.rs` checks available space.
- `src/tray/clipboard.rs` receives Windows clipboard changes. `src/clipboard.rs` detects and deduplicates local download drafts.
- `src/bridge.rs`, `src/browser_install.rs` and `browser/extension/` implement Native Messaging, connection registration and browser rules. `src/update/` handles updates, and `src/bin/pf-release.rs` provides the offline release tool.

See [TESTING.md](TESTING.md) for unit tests, desktop regression tests and frame timing checks.
