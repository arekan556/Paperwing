# Paperwing preview guide

[English home](../README.en.md) · [简体中文](PLATFORMS.md) · [Mobile privacy](../mobile/PRIVACY.md#english)

The [portable Windows x64 app](../README.en.md) remains the official release on the website. Other platforms are in testing on `test/paperwing-platforms`. Once installed, the mobile apps use your device’s download service to save files locally without a computer.

## Choose a preview

Sign in to GitHub and open the [test branch workflow runs](https://github.com/arekan556/Paperwing/actions/workflows/platforms-check.yml?query=branch%3Atest%2Fpaperwing-platforms). Choose a run with a green check, then download and extract the matching item under **Artifacts**. The files expire after 14 days. If no files are available, wait for another successful run. A green check covers that run’s automated checks. Device and browser compatibility testing is ongoing.

| Device | Artifact | How to try it |
| --- | --- | --- |
| Windows x64 | `Paperwing-windows-x86_64` | Extract the entire inner ZIP into a separate folder and launch `Paperwing.exe`. Exit the stable app first. Both versions share your local profile. |
| Linux x86_64 | `Paperwing-linux-x86_64` | Extract the entire `.tar.gz` inside, open the `Paperwing` folder and run `./paperwing`. |
| Mac with Apple silicon | `Paperwing-macos-aarch64` | Extract the inner ZIP to find `Paperwing.app`. Read the signing note below before opening it. |
| Intel Mac | `Paperwing-macos-x86_64` | Follow the same steps. Check **About This Mac** to identify your chip or processor. |
| Android 8 or later | `Paperwing-Android-and-Browsers` | Select `android/Paperwing-Android-preview.apk`. Follow the system prompts only if your device permits installation and you trust the source. |
| iPhone or iPad with iOS or iPadOS 16 or later | `Paperwing-Apple-Simulator` | Includes a simulator build, an Xcode project and screenshots. **No direct installation on a physical device or App Store release is available.** |

- **macOS** previews use ad hoc signatures and have not been notarized by Apple. If macOS blocks the app, leave your security settings in place and wait for a notarized release.
- **Android** previews use temporary test signatures. The app is unavailable on Google Play. A new test APK may fail to update an earlier installation.

## Download on Linux or Mac

The interface is in Simplified Chinese. Open Paperwing, click **新建下载** (New download), paste a direct file link, choose a folder and click **立即下载** (Download now). Keep the app running during transfers. The Windows tray, clipboard prompts and automatic updates are unavailable in these previews.

To send links from desktop Edge or Chrome, use the matching extension included in your preview.

1. Go to **设置 → 浏览器扩展** (Settings → Browser extension), click **注册连接** (Register connection) for your browser, then **打开扩展目录** (Open extension folder).
2. In `edge://extensions/` or `chrome://extensions/`, enable Developer mode, choose **Load unpacked** and select the folder that just opened.
3. Click **重新检测** (Check again) in the extension. Once you see **已连接** (Connected), right-click a link to send it, then review and confirm in Paperwing. Enable only one copy of the extension per browser profile.

## Download on a phone or tablet

Choose a public HTTPS link that returns a file without signing in. A small PDF works well for a first download. The mobile previews do not support magnets, BitTorrent, eD2k, HLS or DASH streams, or cloud storage pages that require a login.

- **Share from a browser.** Share a file link and choose **Paperwing**. Android opens the selection list. On iPhone or iPad, save the draft and open Paperwing. If the review screen doesn’t appear, choose the draft under **待确认** (Pending).
- **Paste links.** Tap **新建下载** (New download) and paste one link per line. Android accepts up to 20 links at a time. On iPhone and iPad, paste up to 100, then tap **识别链接** (Identify links).

Check the domains and filenames, then select the files you want. **Transfers begin only when you tap 开始下载 (Start download).** Paperwing merges duplicate links in a batch and skips links already downloading. Android also skips links still listed as completed. If a filename already exists, Paperwing gives the new file a different name.

On Android, sharing again while reviewing a batch appends new links and preserves unchecked items. If the combined batch would exceed the limit, the original draft remains intact. Finish it before sharing the rest. On iPhone and iPad, later shares appear as separate drafts under **待确认** (Pending).

Tap **打开** (Open) under **已完成** (Completed) to view a file. Removing a record from Paperwing keeps the saved file.

| Device | Storage |
| --- | --- |
| Android | Paperwing checks a temporary copy before saving to `Download/Paperwing`. **Allow about twice the file size in free space** until the temporary copy is cleared. Android 8 and 9 also require storage permission. |
| iPhone or iPad | Open **Files → On My iPhone / On My iPad → Paperwing**. You can also tap **分享** (Share) on a completed download. |

### Mobile browser extensions

Extensions are optional. Physical iPhones and iPads require a properly signed app and bundled extensions. Once installed, enable Paperwing in Safari settings, select files, tap **保存到 Paperwing** (Save to Paperwing) and confirm in the app. The standalone Safari ZIP cannot be installed.

The Firefox for Android 142+ test extension still needs Mozilla signing. Distribution and device compatibility for mobile Edge remain unverified. If an extension is unavailable, use the system share sheet or copy and paste the links. Cancel if you see an unfamiliar receiving app.
