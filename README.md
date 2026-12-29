<p align="center">
  <img src="assets/app.png" width="80" alt="Paperwing">
</p>
<h1 align="center">Paperwing</h1>
<p align="center">
  Paperwing 把下载的文件直接存到本机，无需登录。<br>Windows 正式版免安装，可集中管理网页下载、磁力链接和 BT 种子。
</p>
<p align="center">
  <a href="PORTABLE.md"><img src="https://img.shields.io/badge/Windows-x64-0078D4" alt="Windows x64"></a>
  <a href="https://github.com/arekan556/Paperwing/releases/latest"><img src="https://img.shields.io/github/v/release/arekan556/Paperwing?color=237B55" alt="Paperwing 发布说明"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-56647A" alt="MIT 许可证"></a>
</p>
<p align="center">
  <strong>简体中文</strong> · <a href="README.en.md">English</a>　·　
  <a href="https://arekan556.github.io/Paperwing/">官方网站</a>　·　
  <a href="https://arekan556.github.io/Paperwing/#features">功能一览</a>　·　
  <a href="https://arekan556.github.io/Paperwing/assets/Paperwing-film.mp4">观看 36 秒短片</a>
</p>
<p align="center">
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/Paperwing-Windows-x64.zip"><strong>下载 Windows x64 便携版</strong></a>　·　
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/Paperwing-Extension.zip">单独下载 Edge / Chrome 扩展</a>　·　
  <a href="https://github.com/arekan556/Paperwing/releases/latest/download/SHA256SUMS.txt">SHA-256 校验值</a>
</p>

**其他平台正在测试。** 查看 [Linux、macOS、Android、iPhone 和 iPad 试用指南](docs/PLATFORMS.md)，了解可用的测试包和安装限制。移动端可独立下载公开 HTTPS 文件直链，无需电脑。下文介绍 Windows 正式版。

![Paperwing 全部任务列表，两个示例文件正在下载，一个已暂停，两个已完成](docs/images/downloads.png)

## 功能一览

- **一次选好多个文件**　从 Edge 或 Chrome 筛选网页资源，或粘贴多条链接。Paperwing 会合并重复项，等你勾选确认后再下载。
- **大文件分块下载**　服务器支持分段且能确认文件版本时，多个连接可以分工下载。某段进度停滞时，其他连接可以接手剩余部分。支持续传的任务可从断点继续。
- **只取需要的内容**　从 BT 种子或磁力链接中挑选文件。对于支持的 HLS 和 DASH 点播资源，还能选择画质和音轨。
- **控制带宽，核对结果**　给站点和时间段设置限速，用速度曲线查看传输情况。单文件下载完成后，可用 SHA-256 核对内容。

## 开始第一次下载

1. 下载并完整解压 **Paperwing-Windows-x64.zip**，打开 **Paperwing** 文件夹，双击 **Paperwing.exe**。桌面包已包含可选的浏览器扩展。
2. 按 <kbd>Ctrl</kbd> + <kbd>N</kbd> 新建下载，每行粘贴一个链接。下载单个网页文件时，可先点 **解析** 查看文件名、大小和续传能力。
3. 点 **浏览** 选择保存目录，再点 **立即下载**。想稍后再下，可关闭 **添加后立即下载**，点 **添加任务**。任务会以暂停状态保存，重启后仍可继续。

## 选择要下载的文件

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/batch.png" alt="新建下载列表里有四条链接，已勾选其中三条">
  <br><strong>一次确认多条链接</strong><br>
  浏览器和剪贴板送来的链接会汇到同一个窗口。新链接默认全选，重复链接自动合并。去掉不需要的几项，选一次目录就能开始。
</td>
<td width="50%" valign="top">
  <img src="docs/images/torrent-selection.png" alt="在种子的四个文件中只勾选了 132 MB 的高空摄影视频">
  <br><strong>从整套素材中挑出一个视频</strong><br>
  拖入种子，或在磁力链接旁点「选择文件」。勾选时就能看到所选文件的总大小。漏选了文件，可以在任务详情里补选。取消勾选会保留已下载的文件。
</td>
</tr>
</table>

## 支持的下载方式

| 来源 | 可用功能 | 使用限制 |
| --- | --- | --- |
| HTTP / HTTPS | 动态分块、断点续传、更换链接 | 需要可访问的文件直链。普通百度网盘分享页不能直接下载。 |
| 磁力链接与 BT 种子 | 选择文件，下载中途调整选择 | 支持 BT v1 和含 v1 的混合种子。速度取决于在线节点。 |
| HLS / DASH 点播 | 按画质和音轨语言选择，兼容的分离音视频可合并为 MP4 | 支持未加密的 M3U8 和静态单时段 MPD。不支持直播或受保护的媒体。 |
| eD2k | 查找来源、查看排位、按分块校验 | 需要完整的文件链接。能否开始传输取决于在线来源和对方的上传队列。 |
| 迅雷链接 | 解析链接并按原始资源类型下载 | 原始资源须属于受支持的下载类型。 |

## 管理和恢复下载

- **查找任务**　按 <kbd>Ctrl</kbd> + <kbd>F</kbd> 搜索文件名或来源链接。侧栏按状态和六种文件类型显示匹配数量。切换栏目会保留搜索词，全选只作用于当前栏的搜索结果。
- **查看进度**　打开任务详情，查看速度曲线、连接数、分段进度和剩余时间。空间不足时会显示容量缺口。普通网页下载还可以单独调整「连接上限」。
- **更换失效链接**　在已暂停或失败的网页下载中点「更换链接」，粘贴新地址或从浏览器获取。验证通过后可沿用已有进度，无法确认时可以保留断点或另存副本。
- **核对文件**　下载完成后，打开单文件任务的「校验文件」，粘贴发布者给出的 SHA-256 校验值，核对文件是否一致。

## 连接 Edge 或 Chrome

桌面端可以独立使用。要从浏览器发送链接，请手动加载随包提供的免费扩展，并连接本机的 Paperwing。为避免重复接管，请勿在同一浏览器配置中同时启用手动加载版和商店版。

1. 在 Paperwing 的 **设置 → 浏览器扩展** 中找到对应浏览器，点 **注册连接**，再点 **打开扩展目录**。
2. 打开 `edge://extensions/` 或 `chrome://extensions/`，开启开发人员模式，选择 **加载已解压的扩展**。使用桌面包时选中刚打开的文件夹。单独下载扩展 ZIP 时，选中解压后直接包含 `manifest.json` 的文件夹。
3. 点浏览器工具栏里的 Paperwing 图标，确认显示 **已连接**，即可右键发送网页链接。

以下两项默认关闭，需在 **接管设置** 中分别授权。可随时关闭，详见[扩展隐私政策](https://arekan556.github.io/Paperwing/privacy.html)。

- **网页资源悬浮栏**　按名称、类型和大小筛选文件，跨页保留勾选。分卷压缩包缺卷时会有提示。
- **自动接管下载**　符合规则的公开 HTTPS 文件直链会弹出确认窗口。桌面端确认入队前，浏览器继续下载。未勾选或取消的项目留给浏览器处理。扩展不转发登录凭据。

## 设置带宽、外观和声音

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/schedule.png" alt="每天 09:00 到 18:00 把下载速度限制为 8192 KB/s">
  <br><strong>给会议和游戏留带宽</strong><br>
  在「分时限速」中设置每天的限速时段，结束后自动恢复平时的速度。也可以在「站点规则」里限制某个网站的下载速度和同时下载的任务数。
</td>
<td width="50%" valign="top">
  <img src="docs/images/appearance.png" alt="透明度调至 58%，提示音关闭，鼠标靠近效果、折纸花藤和界面动效开启">
  <br><strong>从高斯模糊到液态玻璃</strong><br>
  在「设置 → 外观与声音」中拖动「透明度」滑块，从 0% 的高斯模糊调到 100% 的液态玻璃。拖动时设置面板只留下调节控件，方便预览主窗口。满意后点「保存设置」。
</td>
</tr>
</table>

- **折纸动效**　在空白的「全部任务」页面点信封，信纸会折成鸟。按住信封画出航线，松手让纸鸟沿线飞行。再点信封或按 <kbd>Esc</kbd> 就能召回。点击玻璃空白处还会开出纸花。「靠近加深蓝色」「折纸花藤」和「界面动效」可分别关闭。
- **下载提示音**　开始和恢复下载时保持安静。完成和失败时的提示音可以在「外观与声音」中试听或关闭。

## 常见问题

<details>
<summary><strong>删除任务会把文件一起删掉吗？</strong></summary>

移至应用内的回收站会保留已完成的文件。未完成的任务会停止，部分临时数据可能被清理。若只是想稍后续传，请用「暂停」。

**永久删除或清空回收站时，默认同时删除本地文件。** 想保留文件，请取消勾选「同时删除本地文件」，再点「仅删除记录」。如果无法确认原文件、文件已被同名替换或无法安全删除，Paperwing 会提示原因。可核对后重试，或只删除记录。

</details>

<details>
<summary><strong>关闭窗口后，怎样让下载继续？</strong></summary>

首次关闭时选择「收至系统托盘」。单击托盘图标即可恢复窗口。普通最小化会保留任务栏按钮。

</details>

<details>
<summary><strong>可以关闭复制链接时的弹窗吗？</strong></summary>

在「设置 → 系统与通知」中关闭「复制链接时唤起下载窗口」。链接识别只在本机进行，不保存剪贴板历史。

</details>

<details>
<summary><strong>应用会自动更新吗？</strong></summary>

自动更新默认关闭。可在「设置 → 软件更新」中手动检查，或选择「仅检查」「自动下载」「空闲安装」。安装前，Paperwing 会验证发布签名和更新包的校验值。

</details>

## 帮助与反馈

查看[便携版使用说明](PORTABLE.md)或[浏览器扩展指南](browser/README.md)。如需[反馈问题](https://github.com/arekan556/Paperwing/issues)，请说明操作步骤、预期结果和实际现象。分享截图前请遮住私人链接和本地路径。

## 许可

[Paperwing](https://github.com/arekan556/Paperwing) 采用 [MIT 许可证](LICENSE)。第三方组件的许可和致谢见[第三方声明](THIRD-PARTY-NOTICES.txt)。
