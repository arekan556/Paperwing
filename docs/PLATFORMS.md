# Paperwing 平台试用指南

[简体中文主页](../README.md) · [English](PLATFORMS.en.md) · [移动端隐私说明](../mobile/PRIVACY.md)

官网正式版仍为 [Windows x64 便携版](../README.md)。其他平台在 `test/paperwing-platforms` 分支测试。手机和平板安装配套应用后，可直接用系统下载服务把文件存到本机，无需电脑。

## 选择测试包

登录 GitHub，打开[测试分支的运行记录](https://github.com/arekan556/Paperwing/actions/workflows/platforms-check.yml?query=branch%3Atest%2Fpaperwing-platforms)。选择带绿色对勾的运行，在 **Artifacts** 中下载对应项目并解压。测试包保留 14 天。没有可用文件时，请等待下一次成功运行。绿色对勾只表示该次自动检查通过，真机和浏览器兼容性仍在测试。

| 设备 | Artifacts 中的名称 | 如何试用 |
| --- | --- | --- |
| Windows x64 | `Paperwing-windows-x86_64` | 把内层 ZIP 完整解压到单独目录，运行 `Paperwing.exe`。请先退出正式版，两者共用用户数据。 |
| Linux x86_64 | `Paperwing-linux-x86_64` | 完整解压里面的 `.tar.gz`，进入 `Paperwing` 文件夹，运行 `./paperwing`。 |
| macOS · Apple Silicon | `Paperwing-macos-aarch64` | 解压里面的 ZIP，得到 `Paperwing.app`。请先阅读下方签名说明。 |
| macOS · Intel | `Paperwing-macos-x86_64` | 同上，在「关于本机」中可查看芯片或处理器。 |
| Android 8 及以上 | `Paperwing-Android-and-Browsers` | 选择 `android/Paperwing-Android-preview.apk`。仅在设备允许且信任来源时按系统提示安装。 |
| iPhone / iPad · iOS / iPadOS 16 及以上 | `Paperwing-Apple-Simulator` | 只有模拟器包、Xcode 项目和截图。**不能直接安装到真机，尚未上架 App Store。** |

- **macOS** 测试包仅有临时签名（ad hoc），未经 Apple 公证。若系统阻止打开，请保留安全设置，等待经公证的版本。
- **Android** 测试包使用临时签名，尚未上架 Google Play，不同批次的 APK 可能无法覆盖安装。

## 在 Linux 和 Mac 上下载

打开 Paperwing，点 **新建下载**，粘贴文件直链，选择保存目录，再点 **立即下载**。下载期间请保持应用运行。Windows 的托盘、复制链接弹窗和自动更新功能暂未提供。

要从桌面 Edge 或 Chrome 发送链接，需手动加载同一测试包附带的扩展。

1. 在 **设置 → 浏览器扩展** 中为相应浏览器点 **注册连接**，再点 **打开扩展目录**。
2. 在 `edge://extensions/` 或 `chrome://extensions/` 开启开发人员模式，点 **加载已解压的扩展**，选择刚打开的目录。
3. 在扩展中点 **重新检测**。显示 **已连接** 后，右键发送链接，再到 Paperwing 核对并确认。每个浏览器配置只启用一份扩展。

## 在手机和平板上下载

使用无需登录、直接返回文件的公开 HTTPS 地址。可先用一个小 PDF 试下载。移动端暂不支持磁力链接、BT、eD2k、HLS / DASH 流媒体或需要登录的网盘分享页。

- **从浏览器分享**　分享文件链接，选择 **Paperwing**。Android 会打开选择列表。iPhone 和 iPad 上先保存到草稿箱，再打开 Paperwing。若未弹出确认页，可点 **待确认** 中的草稿。
- **直接粘贴**　点 **新建下载**，每行粘贴一条链接。Android 每次最多 20 条。iPhone 和 iPad 手动粘贴最多 100 条，粘贴后点 **识别链接**。

分享或粘贴后，请核对域名和文件名，勾选所需项目。**点「开始下载」后才会下载。** 同一批重复链接会合并，正在下载的地址会跳过。Android 还会跳过已完成列表中的相同地址。同名文件另行命名，保留原文件。

Android 确认页打开时，继续分享会把新链接追加进来，已取消勾选的项目保持不选。超出本批容量时保留原草稿，请先处理当前批次，再分享其余链接。iPhone 和 iPad 会将后续分享分别保存在「待确认」中。

在 **已完成** 中点 **打开** 即可查看文件。移除应用内的记录会保留已保存的文件。

| 设备 | 文件位置与空间 |
| --- | --- |
| Android | 先暂存并检查文件，再写入 `Download/Paperwing`。**请预留约两倍文件大小的可用空间**，保存完成后会清理临时副本。Android 8 和 9 还需授予存储权限。 |
| iPhone / iPad | **文件 → 我的 iPhone / 我的 iPad → Paperwing**。也可在已完成的任务中点 **分享**。 |

### 手机浏览器扩展

手机浏览器扩展是可选的。iPhone 和 iPad 真机需要正确签名的应用及配套扩展。安装后在 Safari 设置中启用 Paperwing，选好文件后点 **保存到 Paperwing**，再到应用中确认。单独的 Safari ZIP 无法安装。

Android 版 Firefox 142 及以上的测试扩展尚待 Mozilla 签名。移动版 Edge 的安装渠道与真机兼容性仍待验证。没有可用扩展时，请用系统分享或复制粘贴。若系统提示交给陌生应用，请取消。
