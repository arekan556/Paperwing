<p align="center">
  <img src="assets/app.png" width="96" alt="Peregrine Falcon">
</p>
<h1 align="center">Peregrine Falcon</h1>
<p align="center">
  <strong>一款免安装的 Windows 下载器</strong><br>
  集中管理网页下载、磁力链接和 BT 种子。无需登录，文件直接保存到本地。
</p>
<p align="center">
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest/download/Peregrine-Falcon-1.0-windows-x64.zip"><strong>下载 Windows x64 版</strong></a>　·　
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest/download/Peregrine-Falcon-Extension-1.0.zip">Edge / Chrome 扩展</a>　·　
  <a href="https://arekan556.github.io/Peregrine-Falcon/">官方网站</a>　·　
  <a href="https://github.com/arekan556/Peregrine-Falcon/releases/latest">发布说明</a>
</p>
<p align="center"><strong>简体中文</strong> · <a href="README.en.md">English</a></p>

![全部任务中同时查看视频、压缩包、音频、照片和文档的下载进度](docs/images/downloads.png)

## 选好文件，再开始下载

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/batch.png" alt="四条链接中勾选三条">
  <br><strong>连续点了好几个下载？</strong><br>
  浏览器和剪贴板送来的链接会汇到一个窗口。新链接默认全选，重复的自动合并。去掉不需要的几项，选一次目录就能开始。
</td>
<td width="50%" valign="top">
  <img src="docs/images/torrent-selection.png" alt="从包含四个文件的种子中选出一段视频">
  <br><strong>一整套素材，只想要其中一段视频？</strong><br>
  拖入种子，或在磁力链接旁点「选择文件」。勾选时就能看到所选文件的总大小，确认后只保存选中的文件。
</td>
</tr>
</table>

## 下载大文件时

- **看进度**　打开任务详情，在同一页查看下载速度曲线、连接数、分段进度和剩余时间。空间不足时，还能看到差多少。
- **接着下载**　支持多连接下载和断点续传。普通网页下载链接失效时，可以在暂停或失败的任务中更换地址。确认是同一份文件且服务器支持续传后，就能沿用已有进度。
- **核对文件**　下载完成后，打开单文件任务的「校验文件」，粘贴发布者给出的 SHA-256 校验值，即可核对文件是否一致。

## 支持的下载方式

| 你手里的内容 | 操作 |
| --- | --- |
| HTTP / HTTPS 文件链接 | 按 <kbd>Ctrl</kbd> + <kbd>N</kbd> 新建任务，再粘贴链接，每行一条。单条链接可以先解析，查看文件名和大小。 |
| 磁力链接或 BT 种子 | 粘贴磁力链接，或把种子文件拖进窗口。支持 BT v1 和含 v1 的混合种子。 |
| M3U8 点播链接 | 解析未加密的 HLS 点播列表。如果有多个清晰度，可以先选再下载。 |
| eD2k 或迅雷链接 | 粘贴完整的 eD2k 文件链接，或指向受支持资源的迅雷链接。BT 和 eD2k 的速度取决于在线来源。 |

## 开始使用

桌面压缩包已包含 Edge 和 Chrome 扩展。你可以右键发送单个链接，或打开网页右侧的资源栏，在一页里挑选多个文件。也可以单独开启自动接管，让符合规则的公开 HTTPS 下载直接弹出确认窗口。

1. 完整解压 [Windows 版](https://github.com/arekan556/Peregrine-Falcon/releases/latest/download/Peregrine-Falcon-1.0-windows-x64.zip)，双击 **Peregrine Falcon.exe**。如果只用桌面端，现在就可以开始下载。
2. 在 **设置 → 浏览器扩展** 中，找到对应的浏览器，点 **注册连接**，再点 **打开扩展目录**。
3. 在浏览器的扩展管理页打开开发人员模式，选择 **加载已解压的扩展**，选中刚打开的扩展文件夹。

自动接管和资源悬浮栏默认关闭，可以分别授权。扩展不转发登录凭据，受保护的媒体无法通过它下载。

## 按自己的习惯调整

<table>
<tr>
<td width="50%" valign="top">
  <img src="docs/images/schedule.png" alt="每天 9 点至 18 点限制下载速度">
  <br><strong>给会议和游戏留带宽</strong><br>
  设好每天的限速时段，到点自动恢复平时的速度。也可以只限制某个网站的下载速度和同时下载的任务数。
</td>
<td width="50%" valign="top">
  <img src="docs/images/appearance.png" alt="调节窗口透明度和下载提示音">
  <br><strong>从磨砂到通透</strong><br>
  拖动滑块，实时预览窗口的玻璃效果。开始和恢复下载时保持安静，完成和失败时的提示音可以试听或关闭。
</td>
</tr>
</table>

## 使用小贴士

<details>
<summary><strong>关闭窗口后，怎样让下载继续？</strong></summary>

首次关闭时选择「收至系统托盘」。之后单击托盘图标就能恢复窗口。普通最小化会保留任务栏按钮。

</details>

<details>
<summary><strong>可以关闭复制链接时的弹窗吗？</strong></summary>

可以。在「设置 → 系统与通知」中关闭「复制链接时唤起下载窗口」。识别只在本机进行，不保存剪贴板历史。

</details>

<details>
<summary><strong>应用会自动更新吗？</strong></summary>

默认手动更新。在「设置 → 软件更新」中可以检查更新，也可以选择仅检查、自动下载或空闲安装。

</details>

---

[便携版使用说明](PORTABLE.md) · [浏览器扩展](browser/README.md) · [反馈问题](https://github.com/arekan556/Peregrine-Falcon/issues)
