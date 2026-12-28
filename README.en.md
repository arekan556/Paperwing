<p align="center">
  <img src="assets/app.png" width="96" alt="Peregrine Falcon">
</p>
<h1 align="center">Peregrine Falcon</h1>
<p align="center">
  <strong>A portable download manager for Windows</strong><br>
  Manage web downloads, magnets and torrents in one place. Save files locally with no account.
</p>
<p align="center">
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest"><strong>Download for Windows x64 (latest release)</strong></a>　·　
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest">Edge / Chrome extension (Assets)</a>　·　
  <a href="https://arekan556.github.io/Peregrine-Falcon/">Official website</a>　·　
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest">Release notes</a>
</p>
<p align="center"><a href="README.md">简体中文</a> · <strong>English</strong></p>

![The All Tasks view with video, archive, audio, photo and document downloads](docs/images/downloads.png)

## Choose what to keep

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/batch.png" alt="Three of four incoming links selected">
  <br><strong>Clicked several downloads in a row?</strong><br>
  Links from your browser and clipboard appear in one window. New links are checked by default and duplicates merge. Uncheck anything you don't need and choose a folder once.
</td>
<td width="50%" valign="top">
  <img src="docs/images/torrent-selection.png" alt="One video selected from a four-file torrent">
  <br><strong>Want just one video from a collection?</strong><br>
  Drop in a torrent or click 选择文件 (Select files) next to a magnet. Check the total size as you choose. Only selected files appear in your destination folder.
</td>
</tr>
</table>

## When you're downloading large files

- **Track progress.** Open task details to see a speed graph, active connections, segment progress and estimated time remaining. If disk space runs low, see how much more you need.
- **Pick up where you left off.** Use multiple connections and resume interrupted downloads. If a web link expires, replace it in the paused or failed task. The app can reuse progress when the file matches and the server supports resuming.
- **Check a completed file.** Open 校验文件 (Verify file) on a single-file task and compare its SHA-256 checksum with the one from the publisher.

## What you can download

| Source | How to start |
| --- | --- |
| HTTP / HTTPS files | Press <kbd>Ctrl</kbd> + <kbd>N</kbd> and paste one link per line. Preview a single link to check the filename and size. |
| Magnets and torrents | Paste a magnet or drop a torrent file into the app. BT v1 and hybrid torrents with a v1 component are supported. |
| M3U8 video | Preview an unencrypted, on-demand HLS playlist. Choose a quality level when multiple options are available. |
| eD2k and Xunlei links | Paste an eD2k file link or a Xunlei link to a supported resource. BT and eD2k speeds depend on available peers. |

## Get started

The desktop ZIP includes the optional Edge and Chrome extension. Right-click a link to send it, choose several files from the resource panel on the right side of a page, or let eligible public HTTPS downloads open a confirmation window automatically.

1. In [the latest release](https://github.com/arekan556/Peregrine-Falcon/releases/latest), choose `Peregrine-Falcon-<version>-windows-x64.zip` from Assets (the separate extension uses `Peregrine-Falcon-Extension-<extension-version>.zip`). Extract the entire downloaded Windows ZIP and open **Peregrine Falcon.exe**. That's all you need for the desktop app. Its interface is in Simplified Chinese.
2. Open **设置 → 浏览器扩展** (Settings → Browser extension). Find your browser, click **注册连接** (Register connection), then **打开扩展目录** (Open extension folder).
3. Open the browser's extensions page, enable Developer mode, click **Load unpacked** and select the extension folder you just opened.

Automatic handoff and the resource panel are off by default. Enable either one separately. The extension doesn't forward login credentials or download protected media.

## Make it yours

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/schedule.png" alt="A daily speed limit from 9 AM to 6 PM">
  <br><strong>Leave bandwidth for calls and games</strong><br>
  Set a daily speed limit for busy hours. Normal limits return automatically when the time window ends. You can also limit speed and concurrent downloads for a specific website.
</td>
<td width="50%" valign="top">
  <img src="docs/images/appearance.png" alt="Window transparency and download sound controls">
  <br><strong>From frosted to clear glass</strong><br>
  Move the slider to preview the window background. Starting and resuming are silent. You can preview or turn off completion and failure sounds.
</td>
</tr>
</table>

## Tips

<details>
<summary><strong>Can I keep downloads running after I close the window?</strong></summary>

Choose 收至系统托盘 (Minimize to tray) the first time you close the window. Click the tray icon to bring it back. Minimizing normally keeps the taskbar button visible.

</details>

<details>
<summary><strong>Can I turn off the popup when I copy a link?</strong></summary>

Yes. Under 设置 → 系统与通知 (Settings → System and notifications), turn off 复制链接时唤起下载窗口 (Open the download window when copying links). Link detection runs locally and keeps no clipboard history.

</details>

<details>
<summary><strong>Will the app update automatically?</strong></summary>

Updates are manual by default. Under 设置 → 软件更新 (Settings → Software updates), check for updates or choose automatic checks, automatic downloads or installation while idle.

</details>

---

[Portable app guide in Chinese](PORTABLE.md) · [Extension guide in Chinese](browser/README.md) · [Report an issue](https://github.com/arekan556/Peregrine-Falcon/issues)
