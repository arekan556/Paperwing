<p align="center">
  <img src="assets/app.png" width="80" alt="Paperwing">
</p>
<h1 align="center">Paperwing</h1>
<p align="center">
  Paperwing saves downloads on your device without an account.<br>The portable Windows release manages web downloads, magnets and torrents in one place.
</p>
<p align="center">
  <a href="PORTABLE.md"><img src="https://img.shields.io/badge/Windows-x64-0078D4" alt="Windows x64"></a>
  <a href="https://github.com/arekan556/Paperwing/releases/latest"><img src="https://img.shields.io/github/v/release/arekan556/Paperwing?color=237B55" alt="Paperwing release notes"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-56647A" alt="MIT license"></a>
</p>
<p align="center">
  <a href="README.md">简体中文</a> · <strong>English</strong>　·　
  <a href="https://arekan556.github.io/Paperwing/">Website</a>　·　
  <a href="https://arekan556.github.io/Paperwing/?lang=en#features">Features</a>　·　
  <a href="https://arekan556.github.io/Paperwing/assets/Paperwing-film.mp4">Watch the 36-second tour</a>
</p>
<p align="center">
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/Paperwing-Windows-x64.zip"><strong>Download for Windows x64</strong></a>　·　
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/Paperwing-Extension.zip">Edge / Chrome extension</a>　·　
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/SHA256SUMS.txt">SHA-256 checksums</a>
</p>

**Other platforms are in testing.** See the [Linux, macOS, Android, iPhone and iPad preview guide](docs/PLATFORMS.en.md) for available builds and installation limits. The mobile apps download public HTTPS file links directly on your device without a computer. The instructions below cover the Windows release.

![Paperwing showing five sample downloads, with two running, one paused and two completed](docs/images/downloads.png)

## Features

- **Review a batch in one window.** Pick resources in Edge or Chrome, or paste several links. Paperwing merges duplicates and lets you confirm the selection before starting.
- **Split large downloads across connections.** When the server supports byte ranges and Paperwing can verify the file version, another connection can take over the remaining bytes of a stalled segment. Supported transfers resume from a checkpoint.
- **Choose what to keep.** Select individual files in a torrent or magnet link. Choose the quality and audio track for supported HLS and DASH video on demand.
- **Control bandwidth and verify files.** Set limits by site or time of day, follow the speed graph and check a completed file against its SHA-256 checksum.

## Start your first download

1. Extract **Paperwing-Windows-x64.zip** in full. Open the **Paperwing** folder and double-click **Paperwing.exe**. The desktop app uses Simplified Chinese and includes an optional browser extension.
2. Press <kbd>Ctrl</kbd> + <kbd>N</kbd> and paste one link per line. For a single web link, click **解析** (Preview) to check the filename, size and resume support.
3. Click **浏览** (Browse) to choose a folder, then **立即下载** (Download now). To start later, turn off **添加后立即下载** (Start immediately) and click **添加任务** (Add task). Paused tasks stay in your list after a restart.

## Choose what to download

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/batch.png" alt="Three of four incoming links selected for download">
  <br><strong>Review several links at once</strong><br>
  Links from your browser and clipboard appear in one window. New links are checked by default and duplicates merge. Uncheck anything you don't need and choose a folder once.
</td>
<td width="50%" valign="top">
  <img src="docs/images/torrent-selection.png" alt="Only the 132 MB aerial video selected from a four-file torrent">
  <br><strong>Pick one video from a collection</strong><br>
  Drop in a torrent or click 选择文件 (Select files) next to a magnet. See the total size as you choose. You can add files later in task details. Unchecking a file keeps the copy you already downloaded.
</td>
</tr>
</table>

## Supported downloads

| Source | What you can do | Limits |
| --- | --- | --- |
| HTTP / HTTPS | Split downloads into adaptive segments, resume transfers and replace links. | Requires a direct file link. Ordinary Baidu Netdisk share pages are unsupported. |
| Magnets and torrents | Choose individual files and change the selection during a download. | Supports BT v1 and hybrid torrents with a v1 component. Speed depends on available peers. |
| HLS / DASH video on demand | Choose a quality and audio language. Combine compatible video and audio tracks into one MP4. | Supports unencrypted M3U8 playlists and static, single-period MPD manifests. Live and protected streams are unsupported. |
| eD2k | Find sources, check your queue position and verify each part. | Requires a complete file link. Transfers depend on available sources and their upload queues. |
| Xunlei links | Open the original resource using its download protocol. | The underlying resource must be a supported type. |

## Manage and resume downloads

- **Find a task.** Press <kbd>Ctrl</kbd> + <kbd>F</kbd> to search by filename or source URL. The sidebar counts matches by status and across six file categories. Your search stays in place as you switch sections. Select all applies only to matches in the current section.
- **Track progress.** Open task details to see a speed graph, active connections, segment progress and estimated time remaining. If disk space runs low, see how much more you need. For web downloads, you can also set a per-task 连接上限 (Connection limit).
- **Replace an expired link.** Open a paused or failed web download and click 更换链接 (Replace link). Paste a new address or send one from your browser. Paperwing reuses your progress if verification succeeds. Otherwise, you can keep the partial download or save a separate copy.
- **Verify a file.** Open 校验文件 (Verify file) on a completed single-file task and paste the publisher's SHA-256 checksum to check for a match.

## Connect Edge or Chrome

The desktop app works on its own. To send links from your browser, **load the free bundled extension manually** and connect it to Paperwing on the same PC. To avoid duplicate handoffs, never enable both the unpacked and store versions in the same browser profile.

1. In Paperwing, open **设置 → 浏览器扩展** (Settings → Browser extension). Find your browser, click **注册连接** (Register connection), then **打开扩展目录** (Open extension folder).
2. Open `edge://extensions/` or `chrome://extensions/`, enable Developer mode and choose **Load unpacked**. Select the folder you just opened. If you downloaded the separate extension ZIP, extract it and select the folder containing `manifest.json`.
3. Click the Paperwing toolbar icon and check for **已连接** (Connected). You can now right-click a link to send it to Paperwing.

Both options are off by default. Each requires separate permission in **接管设置** (Handoff settings). You can turn either one off at any time. See the [extension privacy policy](https://arekan556.github.io/Paperwing/privacy.html?lang=en).

- **网页资源悬浮栏 (Resource panel).** Filter files by name, type and size. Selections carry over between pages of results. Paperwing flags missing parts of split archives.
- **自动接管下载 (Automatic handoff).** Review eligible public HTTPS file links in Paperwing. Your browser keeps downloading until the app accepts a task. It also keeps any downloads you skip or cancel. The extension doesn't forward login credentials.

## Adjust bandwidth, appearance and sounds

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/schedule.png" alt="A daily download limit of 8192 KB/s from 9 AM to 6 PM">
  <br><strong>Leave bandwidth for calls and games</strong><br>
  Set a daily limit in 分时限速 (Scheduled limits). Your usual speed limit returns when the time window ends. Under 站点规则 (Site rules), you can also limit speed and concurrent downloads for a specific website.
</td>
<td width="50%" valign="top">
  <img src="docs/images/appearance.png" alt="Transparency at 58%, sounds off, and pointer effects, paper flowers and animations on">
  <br><strong>From Gaussian blur to liquid glass</strong><br>
  Open 设置 → 外观与声音 (Settings → Appearance and sound). Drag 透明度 (Transparency) from Gaussian blur at 0% to liquid glass at 100%. The rest of the panel fades away so you can preview the main window. Click 保存设置 (Save settings) to keep the change.
</td>
</tr>
</table>

- **Try the paper bird.** When 全部任务 (All tasks) is empty, click the envelope to watch a sheet fold into a bird. Drag from the envelope to draw a route, then release to launch the bird. Click the envelope again or press <kbd>Esc</kbd> to call it back. Click an empty spot on the glass to make a paper flower bloom. You can turn off pointer highlights, paper flowers and animations separately.
- **Choose your sounds.** Starting and resuming downloads are silent. Preview or turn off completion and failure sounds in Appearance and sound.

## Frequently asked questions

<details>
<summary><strong>Does removing a task delete my files?</strong></summary>

Moving a task to Paperwing's recycle bin keeps completed files. An unfinished download stops and may lose some temporary data. To resume later, choose 暂停 (Pause).

**Permanently deleting tasks or emptying the bin also deletes local files by default.** To keep the files, uncheck 同时删除本地文件 (Also delete local files) and click 仅删除记录 (Delete records only). If Paperwing can't identify the original file, finds a replacement or can't safely delete the file, it explains why. Check the files and retry, or delete just the records.

</details>

<details>
<summary><strong>Can I keep downloads running after I close the window?</strong></summary>

Choose 收至系统托盘 (Minimize to tray) the first time you close the window. Click the tray icon to bring it back. Minimizing normally keeps the taskbar button visible.

</details>

<details>
<summary><strong>Can I turn off the popup when I copy a link?</strong></summary>

Under 设置 → 系统与通知 (Settings → System and notifications), turn off 复制链接时唤起下载窗口 (Open the download window when copying links). Link detection runs locally and keeps no clipboard history.

</details>

<details>
<summary><strong>Will the app update automatically?</strong></summary>

Automatic updates are off by default. Under 设置 → 软件更新 (Settings → Software updates), check manually or choose automatic checks, automatic downloads or installation while idle. Paperwing verifies the release signature and package checksum before installation.

</details>

## Help and feedback

See the [portable app guide](PORTABLE.md) and [browser extension guide](browser/README.md), both in Simplified Chinese. When [reporting an issue](https://github.com/arekan556/Paperwing/issues), include the steps you took, what you expected and what happened. Hide private links and local paths in screenshots.

## License

[Paperwing](https://github.com/arekan556/Paperwing) is available under the [MIT license](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.txt) for dependency licenses and credits.
